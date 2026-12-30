//! Live decoding for `serve`: one thread per enabled decoder, fed from a bounded IQ
//! subscription of the live pipeline.
//!
//! Decoder threads never take the server state lock and never write to a socket. Messages go
//! into bounded queues per client ([`EventHub`]), so a slow decoder loses (and counts) IQ
//! blocks and a slow client loses events or strips of pictures, and neither delays anybody else.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, Thread};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cq_decoders::lora::{parse_sync_word, LoraModulation};
use cq_decoders::meteor_lrpt::{MsuMrImager, SimgComposer};
use cq_decoders::{DecodedEvent, DecoderRegistry, DecoderSpec};
use cq_engine::{IqChunk, IqSubscription, LiveHandle};
use cq_protocol::{BridgeRpcEvent, DecoderStatus, SimgFrame};
use serde_json::{json, Value};

use crate::cli_ops::describe_event;
use crate::frontend::{parse_utc, DecodeSession, TimeBase};
use crate::history::{History, Listening};

/// Decoders that may run at the same time.
pub const MAX_ACTIVE_DECODERS: usize = 4;

/// IQ blocks queued per decoder, about 2.5 s: enough to ride out an FT8 slot decode.
const IQ_QUEUE_BLOCKS: usize = 256;

/// Events queued per client before the oldest are discarded.
const CLIENT_EVENTS: usize = 256;

/// Strips of pictures queued per client, more than a minute of Meteor and 2.4 MB.
const CLIENT_STRIPS: usize = 64;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panicking holder cannot leave these plain-data structures half-updated.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// --- Event delivery ---

/// Events and encoded `SIMG` frames waiting for one client's writer thread.
#[derive(Default)]
pub struct Outbox {
    events: Mutex<VecDeque<Arc<String>>>,
    strips: Mutex<VecDeque<Arc<Vec<u8>>>>,
    /// The kept picture, asked for by this client. Bounded by the history, so not here.
    replay: Mutex<VecDeque<Arc<Vec<u8>>>>,
    waker: Mutex<Option<Thread>>,
}

impl Outbox {
    /// The thread to unpark when an event arrives.
    pub fn set_waker(&self, thread: Thread) {
        *lock(&self.waker) = Some(thread);
    }

    pub fn pop_event(&self) -> Option<Arc<String>> {
        lock(&self.events).pop_front()
    }

    pub fn pop_strip(&self) -> Option<Arc<Vec<u8>>> {
        lock(&self.strips).pop_front()
    }

    pub fn pop_replay(&self) -> Option<Arc<Vec<u8>>> {
        lock(&self.replay).pop_front()
    }
}

/// Queues `item` for one client, discarding (and counting) the oldest when it is not reading.
fn enqueue<T>(queue: &Mutex<VecDeque<T>>, limit: usize, item: T, dropped: &AtomicU64) {
    let mut queue = lock(queue);
    if queue.len() >= limit {
        queue.pop_front();
        dropped.fetch_add(1, Ordering::Relaxed);
    }
    queue.push_back(item);
}

/// Fans events out to every connected client without ever blocking.
#[derive(Default)]
pub struct EventHub {
    clients: Mutex<Vec<Arc<Outbox>>>,
    dropped: AtomicU64,
    dropped_strips: AtomicU64,
    strip_seq: AtomicU32,
    pub history: Arc<History>,
}

impl EventHub {
    pub fn register(&self) -> Arc<Outbox> {
        let outbox = Arc::new(Outbox::default());
        lock(&self.clients).push(Arc::clone(&outbox));
        outbox
    }

    pub fn unregister(&self, outbox: &Arc<Outbox>) {
        lock(&self.clients).retain(|c| !Arc::ptr_eq(c, outbox));
    }

    /// Events discarded because a client did not read them in time.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Strips discarded because a client did not read them in time.
    pub fn dropped_strips(&self) -> u64 {
        self.dropped_strips.load(Ordering::Relaxed)
    }

    pub fn publish(&self, event: &str, data: Value) {
        let text = serde_json::to_string(&BridgeRpcEvent {
            event: event.to_string(),
            data,
        })
        .unwrap_or_default();
        let text = Arc::new(text);
        self.for_each_client(|client| {
            enqueue(
                &client.events,
                CLIENT_EVENTS,
                Arc::clone(&text),
                &self.dropped,
            );
        });
    }

    /// Keep the history in `dir`, carrying on where an earlier run left it.
    pub fn persist_history_in(&self, dir: PathBuf) {
        self.history.persist_in(dir);
        self.strip_seq
            .store(self.history.next_strip_seq(), Ordering::Relaxed);
    }

    /// Queue the kept picture for one client, ahead of the strips still to come.
    pub fn replay_picture(&self, outbox: &Outbox) {
        // Holding the list of clients keeps a new strip from slipping in between.
        let _clients = lock(&self.clients);
        lock(&outbox.strips).clear();
        *lock(&outbox.replay) = self.history.picture_frames().into();
        if let Some(thread) = lock(&outbox.waker).as_ref() {
            thread.unpark();
        }
    }

    /// Numbers `strip`, so that clients can tell the strips of any two pictures apart.
    fn publish_strip(
        &self,
        decoder: &str,
        mut strip: SimgFrame,
        tuned: (u64, u32),
        simulated: bool,
    ) {
        strip.seq = self.strip_seq.fetch_add(1, Ordering::Relaxed);
        let Ok(frame) = strip.encode() else {
            return;
        };
        let frame = Arc::new(frame);
        let clients = lock(&self.clients);
        self.history
            .record_strip(decoder, &strip, &frame, tuned, simulated);
        for client in clients.iter() {
            enqueue(
                &client.strips,
                CLIENT_STRIPS,
                Arc::clone(&frame),
                &self.dropped_strips,
            );
            if let Some(thread) = lock(&client.waker).as_ref() {
                thread.unpark();
            }
        }
    }

    fn for_each_client(&self, deliver: impl Fn(&Outbox)) {
        for client in lock(&self.clients).iter() {
            deliver(client);
            if let Some(thread) = lock(&client.waker).as_ref() {
                thread.unpark();
            }
        }
    }
}

// --- One decoder ---

/// Control block of one decoder thread. A new one is made every time a decoder is enabled.
#[derive(Default)]
struct Run {
    /// Discard everything and exit: a client disabled the decoder.
    cancel: AtomicBool,
    /// Decode what is already queued, report this reason and exit.
    drain: Mutex<Option<String>>,
    dropped: AtomicU64,
}

#[derive(Default)]
struct Status {
    /// Present exactly while the decoder is enabled.
    run: Option<Arc<Run>>,
    /// Frequency the client asked for or the VFO had; `None` selects the AIS channel pair.
    target_hz: Option<u64>,
    /// `LoRa` sync word the client chose; the outer `None` is the decoder's default.
    #[allow(clippy::option_option)]
    sync_word: Option<Option<u8>>,
    /// `LoRa` spreading factor and bandwidth a client chose. Unlike the rest, outlives the run.
    modulation: Option<LoraModulation>,
    frequencies: Vec<u64>,
    messages: u64,
    dropped: u64,
    last_error: Option<String>,
}

struct Decoder {
    spec: &'static DecoderSpec,
    status: Mutex<Status>,
}

/// Centre to tune for `spec`; for AIS, halfway between its two channels.
fn default_center_hz(spec: &DecoderSpec) -> u64 {
    if spec.id == "ais" {
        162_000_000
    } else {
        spec.default_freq_r1_hz
    }
}

/// Why a receiver covering `min_hz..=max_hz` cannot tune to `freq_hz`, if it cannot.
fn out_of_range(freq_hz: u64, min_hz: u64, max_hz: u64) -> Option<String> {
    let mhz = |hz: u64| hz as f64 / 1e6;
    (!(min_hz..=max_hz).contains(&freq_hz)).then(|| {
        format!(
            "{} MHz is outside this receiver's range ({}-{} MHz)",
            mhz(freq_hz),
            mhz(min_hz),
            mhz(max_hz)
        )
    })
}

/// Builds a session, or explains why the channel cannot be received.
fn open_session(
    spec: &DecoderSpec,
    rate_hz: u32,
    center_hz: u64,
    target_hz: Option<u64>,
    time: TimeBase,
    modulation: Option<LoraModulation>,
) -> Result<DecodeSession, String> {
    let session =
        DecodeSession::for_modulated_iq(spec, rate_hz, center_hz, target_hz, time, modulation)
            .map_err(|e| e.to_string())?;
    // With no target, AIS falls back to the centre when neither of its channels fits.
    if spec.id == "ais"
        && target_hz.is_none()
        && !session
            .channel_freqs_hz()
            .iter()
            .all(|f| [161_975_000, 162_025_000].contains(f))
    {
        return Err(
            "AIS (161.975/162.025 MHz) is outside the captured spectrum: tune to 162 MHz"
                .to_string(),
        );
    }
    Ok(session)
}

// --- The set of decoders ---

/// What a client may choose about `LoRa` when enabling it.
#[derive(Debug, Clone, Copy, Default)]
pub struct LoraChoice<'a> {
    pub sync_word: Option<&'a str>,
    pub spreading_factor: Option<u8>,
    pub bandwidth_hz: Option<u32>,
}

/// The sync word and modulation a [`LoraChoice`] stands for; `None` leaves each as it is.
#[allow(clippy::option_option)]
type LoraSettings = (Option<Option<u8>>, Option<LoraModulation>);

impl LoraChoice<'_> {
    /// Checks what was chosen for decoder `id`; what was not named stays as `kept`.
    fn parse(self, id: &str, kept: Option<LoraModulation>) -> Result<LoraSettings, String> {
        let sync_word = self.sync_word.map(parse_sync_word).transpose()?;
        if sync_word.is_some() && id != "lora" {
            return Err("it has no sync word".to_string());
        }
        if self.spreading_factor.is_none() && self.bandwidth_hz.is_none() {
            return Ok((sync_word, kept));
        }
        if id != "lora" {
            return Err("it has no spreading factor or bandwidth".to_string());
        }
        let old = kept.unwrap_or_default();
        let modulation = LoraModulation::new(
            self.spreading_factor.unwrap_or(old.spreading_factor),
            self.bandwidth_hz.unwrap_or(old.bandwidth_hz),
        )?;
        Ok((sync_word, Some(modulation)))
    }
}

/// What it takes to start a decoder again.
struct Suspended {
    id: &'static str,
    target_hz: Option<u64>,
    #[allow(clippy::option_option)]
    sync_word: Option<Option<u8>>,
}

/// Every registered decoder and whether it is running.
pub struct Decoders {
    all: Vec<Arc<Decoder>>,
    pub hub: Arc<EventHub>,
    /// Centre and rate the running decoders were last checked against.
    checked: Option<(u64, u32)>,
    /// Decoders stopped by a source that is being reconnected, to be started again.
    suspended: Vec<Suspended>,
}

impl Decoders {
    pub fn new() -> Self {
        Self {
            all: DecoderRegistry
                .all()
                .iter()
                .map(|spec| {
                    Arc::new(Decoder {
                        spec,
                        status: Mutex::default(),
                    })
                })
                .collect(),
            hub: Arc::default(),
            checked: None,
            suspended: Vec::new(),
        }
    }

    fn get(&self, id: &str) -> Result<&Arc<Decoder>, String> {
        self.all
            .iter()
            .find(|d| d.spec.id == id)
            .ok_or_else(|| format!("unknown decoder: {id}"))
    }

    /// The running decoders and their channels.
    pub fn listening(&self) -> Vec<Listening> {
        self.all
            .iter()
            .filter_map(|d| {
                let status = lock(&d.status);
                status.run.is_some().then(|| Listening {
                    id: d.spec.id.to_string(),
                    frequencies: status.frequencies.clone(),
                })
            })
            .collect()
    }

    pub fn statuses(&self, live: &LiveHandle) -> Vec<DecoderStatus> {
        let device = live.status().device;
        self.all
            .iter()
            .map(|d| {
                let status = lock(&d.status);
                DecoderStatus {
                    instance: d.spec.id.to_string(),
                    module: d.spec.id.to_string(),
                    enabled: status.run.is_some(),
                    frequencies: status.frequencies.clone(),
                    message_count: status.messages,
                    dropped_blocks: status
                        .run
                        .as_ref()
                        .map_or(status.dropped, |r| r.dropped.load(Ordering::Relaxed)),
                    last_error: status.last_error.clone(),
                    default_frequency: Some(default_center_hz(d.spec)),
                    unavailable: out_of_range(
                        default_center_hz(d.spec),
                        device.min_freq_hz,
                        device.max_freq_hz,
                    ),
                    spreading_factor: (d.spec.id == "lora")
                        .then(|| status.modulation.unwrap_or_default().spreading_factor),
                    bandwidth_hz: (d.spec.id == "lora")
                        .then(|| status.modulation.unwrap_or_default().bandwidth_hz),
                }
            })
            .collect()
    }

    /// Start decoder `id`; `freq_hz` falls back to `vfo_hz`, except for AIS.
    ///
    /// Returns the channels being decoded. Asking again for a running decoder on the same
    /// frequency and `LoRa` settings (or without them) changes nothing.
    #[allow(clippy::too_many_lines)]
    pub fn enable(
        &mut self,
        id: &str,
        freq_hz: Option<u64>,
        lora: LoraChoice<'_>,
        vfo_hz: u64,
        live: &LiveHandle,
    ) -> Result<Vec<u64>, String> {
        let decoder = Arc::clone(self.get(id)?);
        let refuse = |why: String| {
            lock(&decoder.status).last_error = Some(why.clone());
            Err(why)
        };
        let kept = lock(&decoder.status).modulation;
        let (sync_word, modulation) = match lora.parse(id, kept) {
            Ok(parsed) => parsed,
            Err(why) => return refuse(format!("cannot enable {id}: {why}")),
        };
        let (sync_word, running_target) = {
            let status = lock(&decoder.status);
            let running = status.run.is_some();
            if running
                && freq_hz.is_none_or(|f| status.frequencies == [f])
                && sync_word.is_none_or(|w| status.sync_word == Some(w))
                && modulation.unwrap_or_default() == status.modulation.unwrap_or_default()
            {
                return Ok(status.frequencies.clone());
            }
            // Changing one thing keeps the others of the running decoder.
            (
                sync_word.or(status.run.as_ref().and(status.sync_word)),
                status.target_hz.filter(|_| running),
            )
        };
        let source = live.status();
        if !source.running {
            let why = source
                .last_error
                .as_ref()
                .map_or_else(String::new, |e| format!(" (source error: {e})"));
            return refuse(format!("cannot enable {id}: the source is stopped{why}"));
        }
        let others = self
            .all
            .iter()
            .filter(|d| d.spec.id != id && lock(&d.status).run.is_some())
            .count();
        if others >= MAX_ACTIVE_DECODERS {
            return refuse(format!(
                "cannot enable {id}: at most {MAX_ACTIVE_DECODERS} decoders can run at once"
            ));
        }
        let (center, rate) = (source.center_freq_hz, source.sample_rate_hz);
        let nominal = default_center_hz(decoder.spec);
        let half_span = f64::from(rate) / 2.0;
        let half_bw = f64::from(decoder.spec.bandwidth_hz) / 2.0;
        let nominal_fits = (nominal as f64 - center as f64).abs() + half_bw <= half_span;
        // Only override an unrelated VFO offset for globally fixed ADS-B (1090 MHz)
        // or APRS when the VFO is not intentionally parked on Region-2 (144.390 MHz)
        // or ISS (145.825 MHz) APRS. Multi-channel decoders (LoRa, ACARS, FT8, sats)
        // continue following vfo_hz when freq_hz is omitted.
        let vfo_on_other_aprs = (vfo_hz as i64 - 144_390_000).abs() <= 10_000
            || (vfo_hz as i64 - 145_825_000).abs() <= 10_000;
        let use_nominal = nominal_fits && (id == "adsb" || (id == "aprs" && !vfo_on_other_aprs));
        let target = freq_hz.or(running_target).or_else(|| {
            if id == "ais" {
                None
            } else if use_nominal {
                Some(nominal)
            } else {
                Some(vfo_hz)
            }
        });
        let opened = open_session(
            decoder.spec,
            rate,
            center,
            target,
            TimeBase::Relative,
            modulation,
        );
        let frequencies = match opened {
            Ok(session) => session.channel_freqs_hz(),
            Err(why) => return refuse(format!("cannot enable {id}: {why}")),
        };

        let run = Arc::new(Run::default());
        let worker = Worker {
            decoder: Arc::clone(&decoder),
            run: Arc::clone(&run),
            hub: Arc::clone(&self.hub),
            blocks: live.subscribe_iq(IQ_QUEUE_BLOCKS),
            target_hz: target,
            sync_word,
            modulation,
            session: None,
            tuned: ((center, rate), false),
            imager: MsuMrImager::default(),
            composer: SimgComposer::default(),
        };
        // Held across the spawn so that the thread cannot report before it is recorded.
        let mut status = lock(&decoder.status);
        if let Some(old) = status.run.take() {
            old.cancel.store(true, Ordering::SeqCst);
        }
        if let Err(err) = thread::Builder::new()
            .name(format!("cq-dec-{id}"))
            .spawn(move || worker.run())
        {
            let why = format!("cannot enable {id}: {err}");
            status.last_error = Some(why.clone());
            return Err(why);
        }
        *status = Status {
            run: Some(run),
            target_hz: target,
            sync_word,
            modulation,
            frequencies: frequencies.clone(),
            ..Status::default()
        };
        self.checked = Some((center, rate));
        Ok(frequencies)
    }

    /// Stop decoder `id` at a client's request. No message of it is published afterwards.
    pub fn disable(&mut self, id: &str) -> Result<(), String> {
        self.suspended.retain(|s| s.id != id);
        let mut status = lock(&self.get(id)?.status);
        if let Some(run) = status.run.take() {
            run.cancel.store(true, Ordering::SeqCst);
            status.dropped = run.dropped.load(Ordering::Relaxed);
        }
        Ok(())
    }

    /// Stop everything that cannot keep running under the source's current state.
    pub fn follow_source(&mut self, live: &LiveHandle) {
        let source = live.status();
        if !source.running {
            let reason = source.last_error.as_ref().map_or_else(
                || "the source was stopped".to_string(),
                |e| format!("source error: {e}"),
            );
            for decoder in &self.all {
                let mut status = lock(&decoder.status);
                if status.run.is_some() && source.recovery.is_some() {
                    self.suspended.push(Suspended {
                        id: decoder.spec.id,
                        target_hz: status.target_hz,
                        sync_word: status.sync_word,
                    });
                }
                stop_draining(&mut status, &reason);
            }
            // Nothing is coming back, or somebody stopped the source meanwhile.
            if source.recovery.is_none() {
                self.forget_suspended();
            }
            self.checked = None;
            return;
        }
        for old in std::mem::take(&mut self.suspended) {
            let sync_word = old
                .sync_word
                .map(|w| w.map_or_else(|| "any".to_string(), |byte| format!("0x{byte:02X}")));
            // A refusal is kept in that decoder's `lastError`.
            let _ = self.enable(
                old.id,
                old.target_hz,
                LoraChoice {
                    sync_word: sync_word.as_deref(),
                    ..LoraChoice::default()
                },
                source.center_freq_hz,
                live,
            );
        }
        let now = (source.center_freq_hz, source.sample_rate_hz);
        if self.checked == Some(now) {
            return;
        }
        self.checked = Some(now);
        for decoder in &self.all {
            let mut status = lock(&decoder.status);
            if status.run.is_none() {
                continue;
            }
            match open_session(
                decoder.spec,
                now.1,
                now.0,
                status.target_hz,
                TimeBase::Relative,
                status.modulation,
            ) {
                Ok(session) => status.frequencies = session.channel_freqs_hz(),
                Err(why) => stop_draining(&mut status, &why),
            }
        }
    }

    /// Do not restart the decoders that were waiting for the source.
    pub fn forget_suspended(&mut self) {
        self.suspended.clear();
    }

    pub fn shutdown(&mut self) {
        for decoder in &self.all {
            if let Some(run) = lock(&decoder.status).run.take() {
                run.cancel.store(true, Ordering::SeqCst);
            }
        }
    }
}

/// Disable on the server's initiative; the thread reports `reason` once it has finished.
fn stop_draining(status: &mut Status, reason: &str) {
    if let Some(run) = status.run.take() {
        status.dropped = run.dropped.load(Ordering::Relaxed);
        status.last_error = Some(reason.to_string());
        *lock(&run.drain) = Some(reason.to_string());
    }
}

// --- The decoder thread ---

/// The session of one uninterrupted stretch of IQ.
struct Stretch {
    session: DecodeSession,
    generation: u64,
    next_seq: u64,
    simulated: bool,
}

struct Worker {
    decoder: Arc<Decoder>,
    run: Arc<Run>,
    hub: Arc<EventHub>,
    blocks: IqSubscription,
    target_hz: Option<u64>,
    #[allow(clippy::option_option)]
    sync_word: Option<Option<u8>>,
    modulation: Option<LoraModulation>,
    session: Option<Stretch>,
    /// Centre and rate of the latest samples, and whether they were simulated.
    tuned: ((u64, u32), bool),
    /// The unfinished picture while there is no session: it outlives lost blocks and retunes.
    imager: MsuMrImager,
    composer: SimgComposer,
}

impl Worker {
    fn cancelled(&self) -> bool {
        self.run.cancel.load(Ordering::SeqCst)
    }

    fn run(mut self) {
        while !self.cancelled() {
            let draining = lock(&self.run.drain).clone();
            let block = if draining.is_some() {
                self.blocks.try_recv()
            } else {
                self.blocks.recv_timeout(Duration::from_millis(100))
            };
            self.run
                .dropped
                .store(self.blocks.dropped(), Ordering::Relaxed);
            // While draining, a new configuration marks the end of what can be decoded.
            let block = block.filter(|b| {
                draining.is_none()
                    || self
                        .session
                        .as_ref()
                        .is_some_and(|s| s.generation == b.generation)
            });
            match block {
                Some(block) => {
                    if let Err(why) = self.decode(&block) {
                        self.fail(&why);
                    }
                }
                None => {
                    if let Some(reason) = draining {
                        self.finish();
                        self.imager.finish();
                        self.publish_image();
                        self.announce(&reason);
                        return;
                    }
                }
            }
        }
    }

    /// Disable from inside: the new configuration cannot be received.
    fn fail(&mut self, why: &str) {
        let mut status = lock(&self.decoder.status);
        if status
            .run
            .as_ref()
            .is_some_and(|r| Arc::ptr_eq(r, &self.run))
        {
            stop_draining(&mut status, why);
        }
    }

    fn decode(&mut self, block: &IqChunk) -> Result<(), String> {
        let continues = self.session.as_ref().is_some_and(|s| {
            s.generation == block.generation && s.next_seq == block.seq && !block.gap
        });
        if !continues {
            // Retune, restart or lost blocks: decoder state must not span the jump.
            self.finish();
            let rate = block.iq.sample_rate_hz;
            let age = block.captured_at.elapsed().as_secs_f64()
                + block.iq.samples.len() as f64 / f64::from(rate.max(1));
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs_f64();
            let mut session = open_session(
                self.decoder.spec,
                rate,
                block.iq.center_freq_hz,
                self.target_hz,
                TimeBase::Utc(now - age),
                self.modulation,
            )?;
            let mut status = lock(&self.decoder.status);
            if !self.cancelled() && status.run.is_some() {
                status.frequencies = session.channel_freqs_hz();
            }
            drop(status);
            session.swap_imager(&mut self.imager);
            if let Some(sync_word) = self.sync_word {
                session.set_sync_word(sync_word);
            }
            self.tuned = ((block.iq.center_freq_hz, rate), block.simulated);
            self.session = Some(Stretch {
                session,
                generation: block.generation,
                next_seq: block.seq,
                simulated: block.simulated,
            });
        }
        let Some(stretch) = self.session.as_mut() else {
            return Ok(());
        };
        stretch.next_seq = block.seq + 1;
        let events = stretch.session.push_iq(&block.iq.samples);
        let simulated = stretch.simulated;
        self.publish(events, simulated);
        self.publish_image();
        Ok(())
    }

    /// End the current session and publish what its decoder still held. Its picture may go on.
    fn finish(&mut self) {
        if let Some(stretch) = self.session.as_mut() {
            let events = stretch.session.finish();
            let simulated = stretch.simulated;
            self.publish(events, simulated);
            self.publish_image();
        }
        if let Some(mut stretch) = self.session.take() {
            stretch.session.swap_imager(&mut self.imager);
        }
    }

    /// Publish the lines completed by the session, or by the imager when there is none.
    fn publish_image(&mut self) {
        let outputs = self
            .session
            .as_mut()
            .map_or_else(|| self.imager.take(), |s| s.session.take_image());
        if outputs.is_empty() {
            return;
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        // The lock orders publication against `disable`.
        let _status = lock(&self.decoder.status);
        if self.cancelled() {
            return;
        }
        for output in outputs {
            for strip in self.composer.push(output, now_ms) {
                let (tuned, simulated) = self.tuned;
                self.hub
                    .publish_strip(self.decoder.spec.id, strip, tuned, simulated);
            }
        }
    }

    fn publish(&self, events: Vec<DecodedEvent>, simulated: bool) {
        if events.is_empty() {
            return;
        }
        // The lock orders publication against `disable`.
        let mut status = lock(&self.decoder.status);
        if self.cancelled() {
            return;
        }
        for event in events {
            let current = status
                .run
                .as_ref()
                .is_none_or(|r| Arc::ptr_eq(r, &self.run));
            if current {
                status.messages += 1;
            }
            let timestamp_ms =
                parse_utc(&event.timestamp_utc).map(|s| (s * 1_000.0).round() as i64);
            let mut data = json!({
                "decoder": self.decoder.spec.id,
                "instance": self.decoder.spec.id,
                "freqHz": event.freq_hz,
                "timestampUtc": event.timestamp_utc,
                "timestampMs": timestamp_ms,
                "message": describe_event(&event),
                "payload": event.payload,
            });
            if let Some(snr) = event.snr_db_x10 {
                data["snrDb"] = json!(f64::from(snr) / 10.0);
            }
            if simulated {
                data["simulated"] = json!(true);
            }
            self.hub.history.record_message(&data, self.tuned.0);
            self.hub.publish("decoder.frame", data);
        }
    }

    fn announce(&self, reason: &str) {
        if self.cancelled() {
            return;
        }
        self.hub.publish(
            "decoder.status",
            json!({
                "decoder": self.decoder.spec.id,
                "instance": self.decoder.spec.id,
                "enabled": false,
                "reason": reason,
                "message": format!("{} disabled: {reason}", self.decoder.spec.id),
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_that_does_not_read_loses_the_oldest_strips_only() {
        let hub = EventHub::default();
        let (idle, reading) = (hub.register(), hub.register());
        let strip = SimgFrame {
            width: 2,
            row_index: 0,
            row_count: 1,
            channels: 1,
            flags: 0,
            seq: 0,
            timestamp_ms: 0,
            pixels: vec![1, 2],
        };
        let number = |frame: Arc<Vec<u8>>| SimgFrame::decode(&frame).expect("SIMG").seq;
        for n in 0..CLIENT_STRIPS as u32 + 10 {
            hub.publish_strip(
                "meteor-lrpt",
                strip.clone(),
                (137_900_000, 2_048_000),
                false,
            );
            assert_eq!(reading.pop_strip().map(number), Some(n));
        }
        hub.publish("decoder.frame", json!({}));
        assert_eq!(hub.dropped_strips(), 10);
        assert_eq!(hub.dropped(), 0);
        let kept: Vec<u32> = std::iter::from_fn(|| idle.pop_strip())
            .map(number)
            .collect();
        assert_eq!(kept, (10..CLIENT_STRIPS as u32 + 10).collect::<Vec<_>>());
        assert!(idle.pop_event().is_some());
    }
}
