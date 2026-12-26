//! Live decoding for `serve`: one thread per enabled decoder, fed from a bounded IQ
//! subscription of the live pipeline.
//!
//! Decoder threads never take the server state lock and never write to a socket. Messages go
//! into a bounded queue per client ([`EventHub`]), so a slow decoder loses (and counts) IQ
//! blocks and a slow client loses events, and neither delays anybody else.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, Thread};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cq_decoders::{DecodedEvent, DecoderRegistry, DecoderSpec};
use cq_engine::{IqChunk, IqSubscription, LiveHandle};
use cq_protocol::{BridgeRpcEvent, DecoderStatus};
use serde_json::{json, Value};

use crate::cli_ops::describe_event;
use crate::frontend::{parse_utc, DecodeSession, TimeBase};

/// Decoders that may run at the same time.
pub const MAX_ACTIVE_DECODERS: usize = 4;

/// IQ blocks queued per decoder, about 2.5 s: enough to ride out an FT8 slot decode.
const IQ_QUEUE_BLOCKS: usize = 256;

/// Events queued per client before the oldest are discarded.
const CLIENT_EVENTS: usize = 256;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panicking holder cannot leave these plain-data structures half-updated.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// --- Event delivery ---

/// Events waiting for one client's writer thread.
pub struct Outbox {
    queue: Mutex<VecDeque<Arc<String>>>,
    waker: Mutex<Option<Thread>>,
}

impl Outbox {
    /// The thread to unpark when an event arrives.
    pub fn set_waker(&self, thread: Thread) {
        *lock(&self.waker) = Some(thread);
    }

    pub fn pop(&self) -> Option<Arc<String>> {
        lock(&self.queue).pop_front()
    }
}

/// Fans events out to every connected client without ever blocking.
#[derive(Default)]
pub struct EventHub {
    clients: Mutex<Vec<Arc<Outbox>>>,
    dropped: AtomicU64,
}

impl EventHub {
    pub fn register(&self) -> Arc<Outbox> {
        let outbox = Arc::new(Outbox {
            queue: Mutex::new(VecDeque::new()),
            waker: Mutex::new(None),
        });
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

    fn publish(&self, event: &str, data: Value) {
        let text = serde_json::to_string(&BridgeRpcEvent {
            event: event.to_string(),
            data,
        })
        .unwrap_or_default();
        let text = Arc::new(text);
        for client in lock(&self.clients).iter() {
            {
                let mut queue = lock(&client.queue);
                if queue.len() >= CLIENT_EVENTS {
                    queue.pop_front();
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                }
                queue.push_back(Arc::clone(&text));
            }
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
) -> Result<DecodeSession, String> {
    let session = DecodeSession::for_iq(spec, rate_hz, center_hz, target_hz, time)
        .map_err(|e| e.to_string())?;
    // With no target, AIS falls back to the centre when neither of its channels fits.
    if spec.id == "ais"
        && target_hz.is_none()
        && !session
            .channel_freqs_hz()
            .iter()
            .all(|f| [161_975_000, 162_025_000].contains(f))
    {
        return Err(format!(
            "neither AIS channel (161975000 and 162025000 Hz) is inside the captured spectrum: \
             centre {center_hz} Hz, sample rate {rate_hz} Hz"
        ));
    }
    Ok(session)
}

// --- The set of decoders ---

/// Every registered decoder and whether it is running.
pub struct Decoders {
    all: Vec<Arc<Decoder>>,
    pub hub: Arc<EventHub>,
    /// Centre and rate the running decoders were last checked against.
    checked: Option<(u64, u32)>,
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
        }
    }

    fn get(&self, id: &str) -> Result<&Arc<Decoder>, String> {
        self.all
            .iter()
            .find(|d| d.spec.id == id)
            .ok_or_else(|| format!("unknown decoder: {id}"))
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
                }
            })
            .collect()
    }

    /// Start decoder `id`; `freq_hz` falls back to `vfo_hz`, except for AIS.
    ///
    /// Returns the channels being decoded. Asking again for a running decoder on the same
    /// frequency (or without one) changes nothing.
    pub fn enable(
        &mut self,
        id: &str,
        freq_hz: Option<u64>,
        vfo_hz: u64,
        live: &LiveHandle,
    ) -> Result<Vec<u64>, String> {
        let decoder = Arc::clone(self.get(id)?);
        let refuse = |why: String| {
            lock(&decoder.status).last_error = Some(why.clone());
            Err(why)
        };
        {
            let status = lock(&decoder.status);
            if status.run.is_some() && freq_hz.is_none_or(|f| status.frequencies == [f]) {
                return Ok(status.frequencies.clone());
            }
        }
        let source = live.status();
        if !source.running {
            return refuse(format!("cannot enable {id}: the source is stopped"));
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
        let target = freq_hz.or((id != "ais").then_some(vfo_hz));
        let (center, rate) = (source.center_freq_hz, source.sample_rate_hz);
        let frequencies = match open_session(decoder.spec, rate, center, target, TimeBase::Relative)
        {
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
            session: None,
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
            frequencies: frequencies.clone(),
            ..Status::default()
        };
        self.checked = Some((center, rate));
        Ok(frequencies)
    }

    /// Stop decoder `id` at a client's request. No message of it is published afterwards.
    pub fn disable(&mut self, id: &str) -> Result<(), String> {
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
                stop_draining(&mut lock(&decoder.status), &reason);
            }
            self.checked = None;
            return;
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
            ) {
                Ok(session) => status.frequencies = session.channel_freqs_hz(),
                Err(why) => stop_draining(&mut status, &why),
            }
        }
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
    session: Option<Stretch>,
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
            let session = open_session(
                self.decoder.spec,
                rate,
                block.iq.center_freq_hz,
                self.target_hz,
                TimeBase::Utc(now - age),
            )?;
            let mut status = lock(&self.decoder.status);
            if !self.cancelled() && status.run.is_some() {
                status.frequencies = session.channel_freqs_hz();
            }
            drop(status);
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
        Ok(())
    }

    /// End the current session and publish what its decoder still held.
    fn finish(&mut self) {
        if let Some(mut stretch) = self.session.take() {
            let events = stretch.session.finish();
            self.publish(events, stretch.simulated);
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
