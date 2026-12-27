//! The short history `serve` keeps: decoded messages, detected signals, the last picture, and
//! what was being listened to while they arrived.
//!
//! Everything is bounded in entries, age and bytes. It holds what was received, never the
//! source address, a token or the observer's location. An empty answer only means something
//! together with `monitored`: the frequency ranges actually received in the period asked
//! about. A recording being replayed is not reception, so nothing of it is kept.

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cq_engine::{IqChunk, IqSubscription};
use cq_protocol::{HistoryKind, HistoryQueryParams, SimgFrame};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::detect::{self, Detection, Detector};

pub const MAX_MESSAGES: usize = 2_000;
pub const MAX_SIGNALS: usize = 2_000;
pub const MAX_SPANS: usize = 4_000;
/// The looks a sweep takes at one window are gathered into spans of at most this long.
const SWEEP_SPAN_MS: u64 = 60 * 60 * 1_000;
/// A pause longer than this starts another look at a swept window.
const LOOK_GAP_MS: u64 = 100;
/// Entries older than this are forgotten. The last picture is kept whatever its age.
pub const MAX_AGE_MS: u64 = 24 * 60 * 60 * 1_000;
/// Pixels and headers of the last picture, in memory and on disk.
pub const MAX_PICTURE_BYTES: usize = 32 * 1024 * 1024;
/// A decoded message larger than this is kept without its payload.
const MAX_MESSAGE_BYTES: usize = 2_048;
/// A pause in the samples longer than this ends a coverage span.
const SPAN_GAP_MS: u64 = 1_000;
pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 500;
/// Distinct windows and decoder channels listed by one answer.
const MAX_SUMMARY: usize = 64;
/// Seldom enough for the SD card of a Raspberry Pi; a clean exit saves at once.
const SAVE_EVERY: Duration = Duration::from_secs(300);
const RECORDS_FILE: &str = "history.json";
const PICTURE_FILE: &str = "history-picture.bin";

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// What the receiver was set to when something arrived.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    pub center_hz: u64,
    pub sample_rate_hz: u32,
    /// Decoders that were running.
    pub decoders: Vec<String>,
}

/// One decoder and the channels it was on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listening {
    pub id: String,
    pub frequencies: Vec<u64>,
}

/// A stretch of time over which one window was received without interruption.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Span {
    start_ms: u64,
    end_ms: u64,
    center_hz: u64,
    sample_rate_hz: u32,
    /// The usable part of the captured spectrum.
    lo_hz: u64,
    hi_hz: u64,
    decoders: Vec<Listening>,
    simulated: bool,
    /// Blocks the signal detector could not keep up with.
    lost_blocks: u64,
    /// The separate looks of a sweep, as offset from `start_ms` and length. Empty for a span
    /// received without interruption.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    looks: Vec<(u32, u32)>,
}

impl Span {
    /// Time listened to between `since` and `until`, with the first and last moment of it.
    fn listened(&self, since: u64, until: u64) -> Option<(u64, u64, u64)> {
        let clip = |start: u64, end: u64| {
            (start <= until && end >= since).then(|| (start.max(since), end.min(until)))
        };
        if self.looks.is_empty() {
            return clip(self.start_ms, self.end_ms).map(|(a, b)| (b - a, a, b));
        }
        self.looks
            .iter()
            .filter_map(|&(at, ms)| {
                let start = self.start_ms + u64::from(at);
                clip(start, start + u64::from(ms))
            })
            .fold(None, |sum, (a, b)| match sum {
                None => Some((b - a, a, b)),
                Some((ms, first, last)) => Some((ms + b - a, first.min(a), last.max(b))),
            })
    }

    /// The frequencies received: the window without the blind spot at its centre.
    fn received(&self) -> [(u64, u64); 2] {
        let blind = cq_engine::DC_BLIND_HZ;
        [
            (self.lo_hz, self.center_hz.saturating_sub(blind)),
            (self.center_hz.saturating_add(blind), self.hi_hz),
        ]
    }

    /// The span as `history.query` lists it: the looks are counted, not listed.
    fn listed(&self) -> Value {
        let mut out = json!(self);
        if !self.looks.is_empty() {
            out["looks"] = json!(self.looks.len());
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // independent facts about one record
struct Signal {
    id: u64,
    start_ms: u64,
    end_ms: u64,
    freq_hz: u64,
    bandwidth_hz: u32,
    snr_db: f64,
    power_dbfs: f64,
    ongoing: bool,
    steady: bool,
    cut: bool,
    simulated: bool,
    /// Looks of a sweep the signal was seen on; 0 for one followed without interruption.
    /// Between looks it was not observed.
    #[serde(default, skip_serializing_if = "is_zero")]
    looks: u32,
    /// Time it was observed on the air, over all those looks.
    #[serde(default, skip_serializing_if = "is_zero_ms")]
    on_air_ms: u64,
    /// `on_air_ms` before the look in progress.
    #[serde(skip)]
    earlier_ms: u64,
    #[serde(flatten)]
    context: Context,
}

// Serde passes a reference.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero_ms(n: &u64) -> bool {
    *n == 0
}

/// The windows a sweep in progress visits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepPlan {
    pub sample_rate_hz: u32,
    pub centers: Vec<u64>,
}

/// A signal a sweep saw and has not looked for in vain since.
struct Open {
    id: u64,
    freq_hz: u64,
    seen_on_this_look: bool,
}

/// What a sweep remembers between its looks, to tell a signal that is still there from a new one.
#[derive(Default)]
struct Sweeping {
    plan: Option<SweepPlan>,
    open: Vec<Open>,
    /// Detector identifiers of the look in progress that continue an older record.
    alias: BTreeMap<u64, u64>,
}

/// How far apart two sightings of one signal may be measured.
const SAME_SIGNAL_HZ: u64 = 8_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PictureInfo {
    decoder: String,
    start_ms: u64,
    end_ms: u64,
    width: u32,
    height: u32,
    channels: u16,
    /// The picture ended; otherwise it is still arriving or reception was interrupted.
    complete: bool,
    /// Lines were left out because the picture outgrew [`MAX_PICTURE_BYTES`].
    truncated: bool,
    simulated: bool,
    #[serde(flatten)]
    context: Context,
}

#[derive(Default)]
struct Picture {
    info: PictureInfo,
    last_row: u32,
    /// The `SIMG` frames as they were published.
    frames: Vec<Arc<Vec<u8>>>,
    bytes: usize,
}

/// Up to which time entries of each kind have been discarded to stay within bounds.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Forgotten {
    messages: u64,
    signals: u64,
    coverage: u64,
}

#[derive(Default)]
struct Inner {
    messages: VecDeque<Value>,
    signals: VecDeque<Signal>,
    spans: VecDeque<Span>,
    picture: Option<Picture>,
    listening: Vec<Listening>,
    /// The source is a recording: what it holds was not received now.
    replaying: bool,
    forgotten: Forgotten,
    /// Bumped on every change, so that an unchanged history is not written again.
    version: u64,
    picture_version: u64,
    next_signal_id: u64,
    sweep: Sweeping,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Saved {
    messages: Vec<Value>,
    signals: Vec<Signal>,
    spans: Vec<Span>,
    picture: Option<PictureInfo>,
    forgotten: Forgotten,
}

#[derive(Default)]
struct Disk {
    dir: Option<PathBuf>,
    written: u64,
    picture_written: u64,
}

#[derive(Default)]
pub struct History {
    inner: Mutex<Inner>,
    disk: Mutex<Disk>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every update leaves the collections usable.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Drops the oldest entries beyond `max` or older than the retention time.
fn bound<T>(queue: &mut VecDeque<T>, max: usize, now: u64, at: impl Fn(&T) -> u64, mark: &mut u64) {
    while let Some(oldest) = queue.front() {
        if queue.len() <= max && at(oldest).saturating_add(MAX_AGE_MS) >= now {
            break;
        }
        *mark = (*mark).max(at(oldest));
        queue.pop_front();
    }
}

impl Inner {
    fn context(&self, center_hz: u64, sample_rate_hz: u32) -> Context {
        Context {
            center_hz,
            sample_rate_hz,
            decoders: self.listening.iter().map(|l| l.id.clone()).collect(),
        }
    }

    /// Store a sighting of a sweep, adding it to the record of the same signal if the sweep
    /// has not missed it since.
    fn continue_sighting(&mut self, signal: &mut Signal, detector_id: u64) {
        let id = self
            .sweep
            .alias
            .get(&detector_id)
            .copied()
            .or_else(|| {
                self.sweep
                    .open
                    .iter()
                    .find(|o| {
                        !o.seen_on_this_look && o.freq_hz.abs_diff(signal.freq_hz) <= SAME_SIGNAL_HZ
                    })
                    .map(|o| o.id)
            })
            .unwrap_or(detector_id);
        let first_of_look = self.sweep.alias.insert(detector_id, id).is_none();
        signal.id = id;
        let ended = !signal.ongoing && !signal.cut;
        match self.signals.iter_mut().rev().find(|s| s.id == id) {
            Some(known) if known.simulated == signal.simulated => {
                if first_of_look {
                    known.looks += 1;
                    known.earlier_ms = known.on_air_ms;
                }
                known.on_air_ms = known.earlier_ms + signal.on_air_ms;
                known.end_ms = known.end_ms.max(signal.end_ms);
                if signal.snr_db > known.snr_db {
                    known.snr_db = signal.snr_db;
                    known.freq_hz = signal.freq_hz;
                }
                known.power_dbfs = known.power_dbfs.max(signal.power_dbfs);
                known.bandwidth_hz = known.bandwidth_hz.max(signal.bandwidth_hz);
                known.ongoing = signal.ongoing;
                known.cut = signal.cut;
            }
            _ => self.signals.push_back(signal.clone()),
        }
        match self.sweep.open.iter_mut().position(|o| o.id == id) {
            Some(i) if ended => {
                self.sweep.open.swap_remove(i);
            }
            Some(i) => self.sweep.open[i].seen_on_this_look = true,
            None if !ended && self.sweep.open.len() < MAX_SIGNALS => {
                self.sweep.open.push(Open {
                    id,
                    freq_hz: signal.freq_hz,
                    seen_on_this_look: true,
                });
            }
            None => {}
        }
    }

    fn prune(&mut self) {
        let now = now_ms();
        let message_time = |m: &Value| m["timestampMs"].as_u64().unwrap_or(0);
        bound(
            &mut self.messages,
            MAX_MESSAGES,
            now,
            message_time,
            &mut self.forgotten.messages,
        );
        bound(
            &mut self.signals,
            MAX_SIGNALS,
            now,
            |s| s.end_ms,
            &mut self.forgotten.signals,
        );
        bound(
            &mut self.spans,
            MAX_SPANS,
            now,
            |s| s.end_ms,
            &mut self.forgotten.coverage,
        );
    }
}

impl History {
    pub fn set_listening(&self, listening: Vec<Listening>) {
        lock(&self.inner).listening = listening;
    }

    pub fn set_replaying(&self, replaying: bool) {
        lock(&self.inner).replaying = replaying;
    }

    /// Note that a sweep visiting `plan` is in progress, or that none is.
    ///
    /// Ending a sweep keeps what it remembered: its last window is still to be closed.
    pub fn set_sweep(&self, plan: Option<SweepPlan>) {
        let mut inner = lock(&self.inner);
        if plan.is_some() {
            inner.sweep = Sweeping::default();
        }
        inner.sweep.plan = plan;
    }

    fn is_swept(&self, center_hz: u64, sample_rate_hz: u32) -> bool {
        lock(&self.inner)
            .sweep
            .plan
            .as_ref()
            .is_some_and(|p| p.sample_rate_hz == sample_rate_hz && p.centers.contains(&center_hz))
    }

    /// The look at `center_hz` is over: a signal it should have seen and did not is gone.
    fn end_look(&self, center_hz: u64, sample_rate_hz: u32) {
        let mut inner = lock(&self.inner);
        let half = cq_engine::usable_half_hz(sample_rate_hz);
        inner.sweep.alias.clear();
        inner.sweep.open.retain_mut(|open| {
            let off = open.freq_hz.abs_diff(center_hz);
            let covered = off > cq_engine::DC_BLIND_HZ && off <= half;
            let kept = open.seen_on_this_look || !covered;
            open.seen_on_this_look = false;
            kept
        });
    }

    /// Note that the window around `center_hz` was received from `start_ms` to `end_ms`.
    pub fn observe(
        &self,
        center_hz: u64,
        sample_rate_hz: u32,
        simulated: bool,
        (start_ms, end_ms): (u64, u64),
        lost_blocks: u64,
    ) {
        let mut inner = lock(&self.inner);
        if inner.replaying {
            return;
        }
        let half = cq_engine::usable_half_hz(sample_rate_hz);
        let decoders = inner.listening.clone();
        inner.version += 1;
        let swept =
            inner.sweep.plan.as_ref().is_some_and(|p| {
                p.sample_rate_hz == sample_rate_hz && p.centers.contains(&center_hz)
            });
        if swept {
            let known = inner.spans.iter().rev().take(cq_engine::MAX_WINDOWS + 4);
            let found = known
                .enumerate()
                .find(|(_, s)| {
                    !s.looks.is_empty()
                        && s.center_hz == center_hz
                        && s.sample_rate_hz == sample_rate_hz
                        && s.simulated == simulated
                        && start_ms < s.start_ms + SWEEP_SPAN_MS
                })
                .map(|(back, _)| inner.spans.len() - 1 - back);
            // Taken out and put back, so that spans stay in the order they were last extended.
            if let Some(mut span) = found.and_then(|i| inner.spans.remove(i)) {
                let at = start_ms.saturating_sub(span.start_ms) as u32;
                let to = end_ms.saturating_sub(span.start_ms) as u32;
                match span.looks.last_mut() {
                    Some((from, ms)) if u64::from(at) <= u64::from(*from + *ms) + LOOK_GAP_MS => {
                        *ms = (*ms).max(to.saturating_sub(*from));
                    }
                    _ => span.looks.push((at, to.saturating_sub(at))),
                }
                span.end_ms = span.end_ms.max(end_ms);
                span.lost_blocks += lost_blocks;
                inner.spans.push_back(span);
                return;
            }
        } else if let Some(span) = inner.spans.back_mut() {
            if span.looks.is_empty()
                && span.center_hz == center_hz
                && span.sample_rate_hz == sample_rate_hz
                && span.simulated == simulated
                && span.decoders == decoders
                && start_ms <= span.end_ms + SPAN_GAP_MS
            {
                span.end_ms = span.end_ms.max(end_ms);
                span.lost_blocks += lost_blocks;
                return;
            }
        }
        inner.spans.push_back(Span {
            start_ms,
            end_ms,
            center_hz,
            sample_rate_hz,
            lo_hz: center_hz.saturating_sub(half),
            hi_hz: center_hz.saturating_add(half),
            decoders,
            simulated,
            lost_blocks,
            looks: if swept {
                vec![(0, end_ms.saturating_sub(start_ms) as u32)]
            } else {
                Vec::new()
            },
        });
        inner.prune();
    }

    fn next_signal_id(&self) -> u64 {
        lock(&self.inner).next_signal_id
    }

    fn record_signals(
        &self,
        found: Vec<Detection>,
        (center_hz, sample_rate_hz): (u64, u32),
        simulated: bool,
        swept: bool,
        next_id: u64,
    ) {
        let mut inner = lock(&self.inner);
        inner.next_signal_id = next_id;
        if found.is_empty() || inner.replaying {
            return;
        }
        inner.version += 1;
        let context = inner.context(center_hz, sample_rate_hz);
        for d in found {
            let round = |v: f64| (v * 10.0).round() / 10.0;
            let ms = d.end_ms.saturating_sub(d.start_ms);
            let mut signal = Signal {
                id: d.id,
                start_ms: d.start_ms,
                end_ms: d.end_ms,
                freq_hz: d.freq_hz,
                bandwidth_hz: d.bandwidth_hz,
                snr_db: round(d.snr_db),
                power_dbfs: round(d.power_dbfs),
                ongoing: d.ongoing,
                steady: d.steady,
                cut: d.cut,
                simulated,
                looks: u32::from(swept),
                on_air_ms: if swept { ms } else { 0 },
                earlier_ms: 0,
                context: context.clone(),
            };
            if swept {
                inner.continue_sighting(&mut signal, d.id);
                continue;
            }
            // Recent records are at the back.
            match inner.signals.iter_mut().rev().find(|s| s.id == d.id) {
                Some(known) => {
                    signal.context = known.context.clone();
                    *known = signal;
                }
                None => inner.signals.push_back(signal),
            }
        }
        inner.prune();
    }

    /// Keep one `decoder.frame` event, received while the receiver was on `tuned`.
    pub fn record_message(&self, data: &Value, (center_hz, sample_rate_hz): (u64, u32)) {
        let mut message = data.clone();
        if message["timestampMs"].as_u64().is_none() {
            message["timestampMs"] = json!(now_ms());
        }
        if message.to_string().len() > MAX_MESSAGE_BYTES {
            message["payload"] = Value::Null;
            if let Some(text) = message["message"].as_str() {
                message["message"] = json!(text.chars().take(512).collect::<String>());
            }
        }
        let mut inner = lock(&self.inner);
        if inner.replaying {
            return;
        }
        message["context"] = json!(inner.context(center_hz, sample_rate_hz));
        inner.messages.push_back(message);
        inner.version += 1;
        inner.prune();
    }

    /// Keep one strip of a picture; `frame` is `strip` as sent to clients.
    pub fn record_strip(
        &self,
        decoder: &str,
        strip: &SimgFrame,
        frame: &Arc<Vec<u8>>,
        (center_hz, sample_rate_hz): (u64, u32),
        simulated: bool,
    ) {
        let mut inner = lock(&self.inner);
        if inner.replaying {
            return;
        }
        let context = inner.context(center_hz, sample_rate_hz);
        let starts_new = inner.picture.as_ref().is_none_or(|p| {
            p.info.complete
                || p.info.decoder != decoder
                || p.info.width != strip.width
                || p.info.channels != strip.channels
                || strip.row_index < p.last_row
        });
        if starts_new {
            inner.picture = Some(Picture {
                info: PictureInfo {
                    decoder: decoder.to_string(),
                    start_ms: strip.timestamp_ms,
                    width: strip.width,
                    channels: strip.channels,
                    simulated,
                    context,
                    ..PictureInfo::default()
                },
                ..Picture::default()
            });
        }
        inner.version += 1;
        inner.picture_version += 1;
        let Some(picture) = inner.picture.as_mut() else {
            return;
        };
        picture.last_row = strip.row_index;
        picture.info.end_ms = strip.timestamp_ms;
        picture.info.complete |= strip.flags & SimgFrame::FLAG_FINAL_TILE != 0;
        if picture.bytes + frame.len() > MAX_PICTURE_BYTES {
            picture.info.truncated = true;
            return;
        }
        picture.info.height = picture
            .info
            .height
            .max(strip.row_index.saturating_add(strip.row_count));
        picture.bytes += frame.len();
        picture.frames.push(Arc::clone(frame));
    }

    /// The frames of the last picture, oldest first.
    pub fn picture_frames(&self) -> Vec<Arc<Vec<u8>>> {
        lock(&self.inner)
            .picture
            .as_ref()
            .map(|p| p.frames.clone())
            .unwrap_or_default()
    }

    /// The sequence number that follows the kept picture's, so that new strips do not look
    /// older than it to a client.
    pub fn next_strip_seq(&self) -> u32 {
        lock(&self.inner)
            .picture
            .as_ref()
            .and_then(|p| p.frames.last())
            .and_then(|frame| SimgFrame::decode(frame).ok())
            .map_or(0, |strip| strip.seq.wrapping_add(1))
    }

    /// What `history.picture` answers before it sends the frames.
    pub fn picture_summary(&self) -> Value {
        let inner = lock(&self.inner);
        json!({
            "frames": inner.picture.as_ref().map_or(0, |p| p.frames.len()),
            "picture": inner.picture.as_ref().map(|p| &p.info),
            "simulated": inner.picture.as_ref().is_some_and(|p| p.info.simulated),
        })
    }

    /// Answer `history.query`. Lists are newest first.
    #[allow(clippy::too_many_lines)] // one answer, field by field
    pub fn query(&self, params: &HistoryQueryParams) -> Result<Value, String> {
        let now = now_ms();
        let until = params.until_ms.unwrap_or(now);
        let since = params
            .since_ms
            .unwrap_or_else(|| until.saturating_sub(MAX_AGE_MS));
        if since > until {
            return Err("sinceMs is after untilMs".to_string());
        }
        let limit = params
            .limit
            .map_or(DEFAULT_LIMIT, |l| l as usize)
            .min(MAX_LIMIT);
        let wants = |kind| params.kind.is_none_or(|k| k == kind);
        let overlaps = |start: u64, end: u64| start <= until && end >= since;
        let range = match (params.start_hz, params.end_hz) {
            (None, None) => None,
            (Some(lo), Some(hi)) if lo < hi => Some((lo, hi)),
            _ => return Err("startHz and endHz go together, the first below".to_string()),
        };

        let inner = lock(&self.inner);
        let spans: Vec<(&Span, (u64, u64, u64))> = inner
            .spans
            .iter()
            .rev()
            .filter_map(|s| Some((s, s.listened(since, until)?)))
            .collect();
        let mut windows: BTreeMap<(u64, u64), (u64, u64, u64)> = BTreeMap::new();
        let mut channels: BTreeMap<(&str, u64), u64> = BTreeMap::new();
        let mut total_ms = 0;
        let mut lost_blocks = 0;
        for &(span, (ms, first, last)) in &spans {
            total_ms += ms;
            lost_blocks += span.lost_blocks;
            let window = windows
                .entry((span.lo_hz, span.hi_hz))
                .or_insert((0, first, last));
            *window = (window.0 + ms, window.1.min(first), window.2.max(last));
            for decoder in &span.decoders {
                for &freq in &decoder.frequencies {
                    *channels.entry((&decoder.id, freq)).or_default() += ms;
                }
            }
        }
        let seconds = |ms: u64| (ms as f64 / 100.0).round() / 10.0;
        let messages: Vec<&Value> = inner
            .messages
            .iter()
            .rev()
            .filter(|m| {
                let at = m["timestampMs"].as_u64().unwrap_or(0);
                overlaps(at, at)
            })
            .collect();
        let mut signals: Vec<&Signal> = inner
            .signals
            .iter()
            .filter(|s| overlaps(s.start_ms, s.end_ms))
            .filter(|s| {
                let half = u64::from(s.bandwidth_hz) / 2;
                range.is_none_or(|(lo, hi)| s.freq_hz + half >= lo && s.freq_hz <= hi + half)
            })
            .collect();
        signals.sort_by_key(|s| std::cmp::Reverse(s.start_ms));
        let taken = |wanted: bool| if wanted { limit } else { 0 };
        let messages_shown = taken(wants(HistoryKind::Messages));
        let signals_shown = taken(wants(HistoryKind::Signals));
        let coverage_shown = taken(params.kind == Some(HistoryKind::Coverage));
        let picture = inner.picture.as_ref().map(|p| &p.info);
        let simulated = spans.iter().any(|(s, _)| s.simulated)
            || messages.iter().any(|m| m["simulated"] == true)
            || signals.iter().any(|s| s.simulated)
            || picture.is_some_and(|p| p.simulated);

        let mut answer = json!({
            "nowMs": now,
            "sinceMs": since,
            "untilMs": until,
            "monitoredSeconds": seconds(total_ms),
            "monitored": windows
                .iter()
                .take(MAX_SUMMARY)
                .map(|(&(lo, hi), &(ms, first, last))| json!({
                    "loHz": lo,
                    "hiHz": hi,
                    "seconds": seconds(ms),
                    "firstMs": first,
                    "lastMs": last,
                }))
                .collect::<Vec<_>>(),
            "monitoredDecoders": channels
                .iter()
                .take(MAX_SUMMARY)
                .map(|(&(id, freq), &ms)| json!({ "id": id, "freqHz": freq, "seconds": seconds(ms) }))
                .collect::<Vec<_>>(),
            "detector": {
                "thresholdDb": detect::ON_DB,
                "blindAroundCenterHz": detect::DC_GUARD_HZ,
                "lostBlocks": lost_blocks,
            },
            // Older entries than these were discarded to stay within bounds.
            "forgottenBeforeMs": &inner.forgotten,
            "messageCount": messages.len(),
            "messages": messages.iter().take(messages_shown).collect::<Vec<_>>(),
            "signalCount": signals.len(),
            "steadySignalCount": signals.iter().filter(|s| s.steady).count(),
            "signals": signals.iter().take(signals_shown).collect::<Vec<_>>(),
            "coverage": spans
                .iter()
                .take(coverage_shown)
                .map(|(s, _)| s.listed())
                .collect::<Vec<_>>(),
            "lastPicture": if wants(HistoryKind::Pictures) { json!(picture) } else { Value::Null },
        });
        if let Some(range) = range {
            answer["range"] = range_report(&spans, range);
        }
        if simulated {
            answer["simulated"] = json!(true);
        }
        Ok(answer)
    }

    // --- Persistence ---

    /// Load what an earlier run left in `dir` and keep it up to date there.
    pub fn persist_in(self: &Arc<Self>, dir: PathBuf) {
        if let Err(err) = self.load(&dir) {
            eprintln!(
                "cq-sentinel serve: warning: history in {} not loaded: {err}",
                dir.display()
            );
        }
        lock(&self.disk).dir = Some(dir);
        let history = Arc::downgrade(self);
        let spawned = thread::Builder::new()
            .name("cq-history-save".to_string())
            .spawn(move || loop {
                thread::sleep(SAVE_EVERY);
                let Some(history) = history.upgrade() else {
                    return;
                };
                history.save_reporting();
            });
        if let Err(err) = spawned {
            eprintln!("cq-sentinel serve: warning: history is saved only on exit: {err}");
        }
    }

    pub fn save_reporting(&self) {
        if let Err(err) = self.save() {
            eprintln!("cq-sentinel serve: warning: history not saved: {err}");
        }
    }

    /// Simulated entries are never written: they must not turn up in a later real session.
    fn save(&self) -> io::Result<()> {
        let mut disk = lock(&self.disk);
        let Some(dir) = disk.dir.clone() else {
            return Ok(());
        };
        let (saved, frames, version, picture_version) = {
            let inner = lock(&self.inner);
            if inner.version == disk.written {
                return Ok(());
            }
            let picture = inner.picture.as_ref().filter(|p| !p.info.simulated);
            let saved = Saved {
                messages: inner
                    .messages
                    .iter()
                    .filter(|m| m["simulated"] != true)
                    .cloned()
                    .collect(),
                signals: inner
                    .signals
                    .iter()
                    .filter(|s| !s.simulated)
                    .cloned()
                    .collect(),
                spans: inner
                    .spans
                    .iter()
                    .filter(|s| !s.simulated)
                    .cloned()
                    .collect(),
                picture: picture.map(|p| p.info.clone()),
                forgotten: inner.forgotten.clone(),
            };
            let frames = (inner.picture_version != disk.picture_written)
                .then(|| picture.map(|p| p.frames.clone()))
                .flatten();
            (saved, frames, inner.version, inner.picture_version)
        };
        // Nothing to remember and nothing remembered before: leave no files behind.
        let empty = saved.messages.is_empty()
            && saved.signals.is_empty()
            && saved.spans.is_empty()
            && saved.picture.is_none();
        if empty && !dir.join(RECORDS_FILE).exists() {
            return Ok(());
        }
        fs::create_dir_all(&dir)?;
        if let Some(frames) = frames {
            write_private(&dir.join(PICTURE_FILE), |file| {
                for frame in &frames {
                    file.write_all(&(frame.len() as u32).to_le_bytes())?;
                    file.write_all(frame)?;
                }
                Ok(())
            })?;
        }
        write_private(&dir.join(RECORDS_FILE), |file| {
            serde_json::to_writer(file, &saved).map_err(io::Error::from)
        })?;
        disk.written = version;
        disk.picture_written = picture_version;
        Ok(())
    }

    fn load(&self, dir: &Path) -> io::Result<()> {
        // Far more than what is ever written.
        const MAX_RECORDS_BYTES: u64 = 32 * 1024 * 1024;
        let file = match fs::File::open(dir.join(RECORDS_FILE)) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        let saved: Saved =
            serde_json::from_reader(io::BufReader::new(file.take(MAX_RECORDS_BYTES)))?;
        let picture = saved.picture.and_then(|info| {
            let mut bytes = Vec::new();
            fs::File::open(dir.join(PICTURE_FILE))
                .ok()?
                .take(2 * MAX_PICTURE_BYTES as u64)
                .read_to_end(&mut bytes)
                .ok()?;
            let mut picture = Picture {
                info,
                ..Picture::default()
            };
            let mut rest = bytes.as_slice();
            while let Some((len, tail)) = rest.split_first_chunk::<4>() {
                let len = u32::from_le_bytes(*len) as usize;
                let frame = tail.get(..len)?;
                let strip = SimgFrame::decode(frame).ok()?;
                if picture.bytes + len > MAX_PICTURE_BYTES {
                    break;
                }
                picture.bytes += len;
                picture.last_row = strip.row_index;
                picture.frames.push(Arc::new(frame.to_vec()));
                rest = &tail[len..];
            }
            Some(picture)
        });
        let mut inner = lock(&self.inner);
        inner.messages = saved.messages.into();
        inner.signals = saved.signals.into();
        for signal in &mut inner.signals {
            signal.cut |= signal.ongoing;
            signal.ongoing = false;
        }
        inner.next_signal_id = inner.signals.iter().map(|s| s.id + 1).max().unwrap_or(0);
        inner.spans = saved.spans.into();
        inner.picture = picture;
        inner.forgotten = saved.forgotten;
        inner.prune();
        Ok(())
    }
}

/// Write `path` through a temporary file that only this user can read.
fn write_private(
    path: &Path,
    write: impl FnOnce(&mut io::BufWriter<fs::File>) -> io::Result<()>,
) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&tmp).and_then(|file| {
        let mut file = io::BufWriter::new(file);
        write(&mut file)?;
        file.flush()
    });
    let result = written.and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Time listened and last moment, if ever.
type Heard = Option<(u64, u64)>;

/// When each part of `lo..=hi` was looked at, given the spans of the period asked about.
fn range_report(spans: &[(&Span, (u64, u64, u64))], (lo, hi): (u64, u64)) -> Value {
    let mut edges = vec![lo, hi];
    for (span, _) in spans {
        for (a, b) in span.received() {
            edges.extend([a, b].into_iter().filter(|&f| f > lo && f < hi));
        }
    }
    edges.sort_unstable();
    edges.dedup();
    // Each piece with the time listened to it and the last moment; equal neighbours joined.
    let mut parts: Vec<(u64, u64, Heard)> = Vec::new();
    for pair in edges.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let heard = spans
            .iter()
            .filter(|(s, _)| s.received().iter().any(|&(x, y)| x <= a && y >= b))
            .fold(None, |sum: Heard, &(_, (ms, _, last))| {
                let (total, latest) = sum.unwrap_or_default();
                Some((total + ms, latest.max(last)))
            });
        match parts.last_mut() {
            Some(part) if part.2 == heard => part.1 = b,
            _ => parts.push((a, b, heard)),
        }
    }
    json!({
        "startHz": lo,
        "endHz": hi,
        "looked": parts
            .iter()
            .filter_map(|&(a, b, heard)| heard.map(|(ms, last)| json!({
                "loHz": a,
                "hiHz": b,
                "seconds": (ms as f64 / 100.0).round() / 10.0,
                "lastMs": last,
            })))
            .collect::<Vec<_>>(),
        "notLooked": parts
            .iter()
            .filter(|p| p.2.is_none())
            .map(|&(a, b, _)| json!({ "loHz": a, "hiHz": b }))
            .collect::<Vec<_>>(),
    })
}

// --- Watching the captured window ---

/// The detector of the window being received.
struct Following {
    generation: u64,
    detector: Detector,
    /// Centre and sample rate.
    tuned: (u64, u32),
    simulated: bool,
    /// This window is one look of a sweep. Decided when it starts, so that the sweep ending
    /// does not change how its last look is recorded.
    swept: bool,
}

impl Following {
    fn record(&self, history: &History, found: Vec<Detection>) {
        history.record_signals(
            found,
            self.tuned,
            self.simulated,
            self.swept,
            self.detector.next_id(),
        );
    }

    /// Stop following this window.
    fn close(mut self, history: &History) {
        let found = self.detector.finish();
        self.record(history, found);
        if self.swept {
            history.end_look(self.tuned.0, self.tuned.1);
        }
    }
}

/// Detect signals in `blocks` and note what was received, until the history is dropped.
pub fn watch(blocks: IqSubscription, history: &Arc<History>) -> io::Result<()> {
    let history = Arc::downgrade(history);
    thread::Builder::new()
        .name("cq-history".to_string())
        .spawn(move || {
            let mut current: Option<Following> = None;
            let mut dropped = 0;
            loop {
                let waited = Instant::now();
                let block = blocks.recv_timeout(Duration::from_millis(200));
                let Some(history) = history.upgrade() else {
                    return;
                };
                let lost = blocks.dropped() - dropped;
                dropped += lost;
                if let Some(block) = block {
                    follow(&history, &mut current, &block, lost);
                    continue;
                }
                // Stopped, or nothing arrives: nothing stays on the air.
                if let Some(window) = current.take() {
                    window.close(&history);
                }
                // A closed pipeline answers at once.
                if waited.elapsed() < Duration::from_millis(10) {
                    thread::sleep(Duration::from_millis(200));
                }
            }
        })
        .map(drop)
}

fn follow(history: &History, current: &mut Option<Following>, block: &IqChunk, lost: u64) {
    let tuned = (block.iq.center_freq_hz, block.iq.sample_rate_hz);
    let duration = block.iq.samples.len() as u64 * 1_000 / u64::from(tuned.1.max(1));
    let age = block.captured_at.elapsed().as_millis() as u64;
    let start = now_ms().saturating_sub(age + duration);

    let changed = current.as_ref().is_none_or(|w| {
        w.generation != block.generation || w.tuned != tuned || w.simulated != block.simulated
    });
    if changed {
        if let Some(window) = current.take() {
            window.close(history);
        }
        *current = Some(Following {
            generation: block.generation,
            detector: Detector::new(tuned.0, tuned.1, history.next_signal_id()),
            tuned,
            simulated: block.simulated,
            swept: history.is_swept(tuned.0, tuned.1),
        });
    }
    history.observe(
        tuned.0,
        tuned.1,
        block.simulated,
        (start, start + duration),
        lost,
    );
    if let Some(window) = current.as_mut() {
        let found = window.detector.push(&block.iq.samples, start);
        window.record(history, found);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 2_048_000;

    fn query(history: &History, params: Value) -> Value {
        let params = serde_json::from_value(params).expect("params");
        history.query(&params).expect("answer")
    }

    fn listening(id: &str, freq: u64) -> Vec<Listening> {
        vec![Listening {
            id: id.to_string(),
            frequencies: vec![freq],
        }]
    }

    fn strip(row: u32, flags: u16, at: u64) -> (SimgFrame, Arc<Vec<u8>>) {
        let strip = SimgFrame {
            width: 4,
            row_index: row,
            row_count: 8,
            channels: 1,
            flags,
            seq: row,
            timestamp_ms: at,
            pixels: vec![row as u8; 32],
        };
        let frame = Arc::new(strip.encode().expect("SIMG"));
        (strip, frame)
    }

    fn push_strip(history: &History, row: u32, flags: u16, simulated: bool) {
        let (strip, frame) = strip(row, flags, now_ms());
        history.record_strip(
            "meteor-lrpt",
            &strip,
            &frame,
            (137_900_000, RATE),
            simulated,
        );
    }

    fn message(history: &History, at: u64, text: &str, simulated: bool) {
        let mut data = json!({ "decoder": "aprs", "timestampMs": at, "message": text });
        if simulated {
            data["simulated"] = json!(true);
        }
        history.record_message(&data, (144_800_000, RATE));
    }

    #[test]
    fn silence_is_only_reported_for_what_was_monitored() {
        let history = History::default();
        let now = now_ms();
        history.set_listening(listening("aprs", 144_800_000));
        history.observe(145_312_000, RATE, false, (now - 60_000, now - 59_000), 0);
        // Contiguous blocks extend the span; a pause starts another.
        history.observe(145_312_000, RATE, false, (now - 59_000, now - 30_000), 2);
        history.set_listening(Vec::new());
        history.observe(97_000_000, RATE, false, (now - 20_000, now - 10_000), 0);
        message(&history, now - 45_000, "hello", false);

        let all = query(&history, json!({}));
        assert_eq!(all["monitoredSeconds"], 40.0);
        let ranges: Vec<(u64, u64, f64)> = all["monitored"]
            .as_array()
            .expect("monitored")
            .iter()
            .map(|w| {
                (
                    w["loHz"].as_u64().unwrap(),
                    w["hiHz"].as_u64().unwrap(),
                    w["seconds"].as_f64().unwrap(),
                )
            })
            .collect();
        let half = cq_engine::usable_half_hz(RATE);
        assert_eq!(
            ranges,
            [
                (97_000_000 - half, 97_000_000 + half, 10.0),
                (145_312_000 - half, 145_312_000 + half, 30.0),
            ]
        );
        assert_eq!(
            all["monitoredDecoders"],
            json!([{ "id": "aprs", "freqHz": 144_800_000u64, "seconds": 30.0 }])
        );
        assert_eq!(all["messages"][0]["context"]["centerHz"], 144_800_000u64);
        assert_eq!(all["detector"]["lostBlocks"], 2);

        // A period in which the receiver was elsewhere says so.
        let later = query(&history, json!({ "sinceMs": now - 25_000 }));
        assert_eq!(later["messageCount"], 0);
        assert_eq!(later["monitoredDecoders"], json!([]));
        assert_eq!(later["monitored"].as_array().expect("monitored").len(), 1);
        let nothing = query(&history, json!({ "untilMs": now - 120_000 }));
        assert_eq!(nothing["monitored"], json!([]));
        assert_eq!(nothing["monitoredSeconds"], 0.0);
        assert!(history
            .query(&HistoryQueryParams {
                since_ms: Some(2),
                until_ms: Some(1),
                ..HistoryQueryParams::default()
            })
            .is_err());
    }

    fn seen(id: u64, freq_hz: u64, at: (u64, u64), ongoing: bool) -> Detection {
        Detection {
            id,
            start_ms: at.0,
            end_ms: at.1,
            freq_hz,
            bandwidth_hz: 4_000,
            snr_db: 30.0,
            power_dbfs: -20.0,
            ongoing,
            steady: false,
            cut: ongoing,
        }
    }

    #[test]
    fn a_swept_window_was_monitored_only_while_it_was_looked_at() {
        let history = History::default();
        let (home, other) = (145_000_000, 146_000_000);
        history.set_sweep(Some(SweepPlan {
            sample_rate_hz: RATE,
            centers: vec![home, other],
        }));
        let now = now_ms();
        // Two looks of a second at one window, with the other one in between.
        let first = now - 9_000;
        history.observe(home, RATE, false, (first, first + 1_000), 0);
        let found = vec![seen(1, 144_800_000, (first, first + 800), true)];
        history.record_signals(found, (home, RATE), false, true, 2);
        history.end_look(home, RATE);
        history.observe(other, RATE, false, (first + 1_000, first + 2_000), 0);
        history.end_look(other, RATE);
        let second = now - 4_000;
        history.observe(home, RATE, false, (second, second + 1_000), 0);
        let found = vec![seen(2, 144_800_000, (second, second + 500), true)];
        history.record_signals(found, (home, RATE), false, true, 3);
        // The sweep ends before the detector of its last window is closed.
        history.set_sweep(None);
        let found = vec![seen(2, 144_800_000, (second, second + 800), true)];
        history.record_signals(found, (home, RATE), false, true, 3);
        history.end_look(home, RATE);

        let mut params = json!({ "startHz": 144_700_000, "endHz": 144_900_000 });
        let mut between = |from: u64, to: u64| {
            params["sinceMs"] = json!(from);
            params["untilMs"] = json!(to);
            query(&history, params.clone())
        };
        let gap = between(now - 6_500, now - 5_000);
        assert_eq!(gap["range"]["looked"], json!([]), "{gap}");
        assert_eq!(gap["range"]["notLooked"][0]["loHz"], 144_700_000);
        let all = between(now - 60_000, now);
        assert_eq!(all["range"]["looked"][0]["seconds"], 2.0, "{all}");
        assert_eq!(all["range"]["looked"][0]["lastMs"], now - 3_000);
        assert_eq!(all["monitoredSeconds"], 3.0);

        // One record, with the time observed.
        let after = query(&history, json!({ "kind": "coverage" }));
        assert_eq!(after["signalCount"], 1, "{after}");
        assert_eq!(after["coverage"][0]["looks"], 2, "{after}");
        let signal = &between(now - 60_000, now)["signals"][0];
        assert_eq!(signal["looks"], 2, "{signal}");
        assert_eq!(signal["onAirMs"], 1_600, "{signal}");
        assert_eq!(signal["startMs"], now - 9_000);
    }

    #[test]
    fn a_replayed_recording_is_not_reception() {
        let history = History::default();
        history.set_replaying(true);
        history.observe(144_800_000, RATE, false, (now_ms() - 1_000, now_ms()), 0);
        message(&history, now_ms(), "from a file", false);
        push_strip(&history, 0, 0, false);
        let all = query(&history, json!({}));
        assert_eq!(all["monitored"], json!([]));
        assert_eq!(all["messageCount"], 0);
        assert_eq!(all["lastPicture"], Value::Null);
    }

    #[test]
    fn it_is_bounded_in_entries_age_and_picture_bytes_and_says_so() {
        let history = History::default();
        let now = now_ms();
        message(&history, now - MAX_AGE_MS - 5_000, "too old", false);
        for n in 0..MAX_MESSAGES + 3 {
            message(&history, now - 1_000, &format!("{n}"), false);
        }
        let all = query(&history, json!({ "limit": 100_000 }));
        assert_eq!(all["messageCount"], MAX_MESSAGES);
        assert_eq!(all["messages"].as_array().expect("list").len(), MAX_LIMIT);
        assert_eq!(
            all["messages"][0]["message"],
            format!("{}", MAX_MESSAGES + 2)
        );
        assert_eq!(all["forgottenBeforeMs"]["messages"], now - 1_000);

        let only = query(&history, json!({ "kind": "signals" }));
        assert_eq!(only["messages"], json!([]));
        assert_eq!(only["messageCount"], MAX_MESSAGES);

        let big = Arc::new(vec![0; MAX_PICTURE_BYTES / 2 + 1]);
        for row in [0, 8] {
            history.record_strip("meteor-lrpt", &strip(row, 0, now).0, &big, (1, RATE), false);
        }
        assert_eq!(history.picture_frames().len(), 1);
        assert_eq!(history.picture_summary()["picture"]["truncated"], true);

        message(&history, now, &"x".repeat(10_000), false);
        let last = query(&history, json!({ "limit": 1 }));
        assert!(last["messages"][0].to_string().len() < MAX_MESSAGE_BYTES);
    }

    #[test]
    fn the_last_picture_is_replaced_by_the_next_one_only() {
        let history = History::default();
        for row in [0, 8, 16] {
            push_strip(&history, row, 0, false);
        }
        push_strip(&history, 16, SimgFrame::FLAG_FINAL_TILE, false);
        let first = history.picture_summary();
        assert_eq!(first["frames"], 4);
        assert_eq!(first["picture"]["height"], 24);
        assert_eq!(first["picture"]["complete"], true);
        push_strip(&history, 0, 0, false);
        assert_eq!(history.picture_summary()["frames"], 1);
        push_strip(&history, 80, 0, false);
        // Reception restarted without ending the picture.
        push_strip(&history, 0, 0, false);
        assert_eq!(history.picture_summary()["frames"], 1);
    }

    #[test]
    fn it_survives_a_restart_without_simulated_entries() {
        let dir = std::env::temp_dir().join(format!("cq-history-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let history = Arc::new(History::default());
        history.persist_in(dir.clone());
        history.save().expect("nothing to save");
        assert!(!dir.exists());

        let now = now_ms();
        history.observe(144_800_000, RATE, false, (now - 5_000, now), 0);
        message(&history, now, "real", false);
        message(&history, now, "made up", true);
        push_strip(&history, 0, 0, false);
        push_strip(&history, 8, SimgFrame::FLAG_FINAL_TILE, false);
        history.save().expect("save");
        #[cfg(unix)]
        for name in [RECORDS_FILE, PICTURE_FILE] {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.join(name))
                .expect(name)
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "{name}");
        }

        let restarted = Arc::new(History::default());
        restarted.persist_in(dir.clone());
        let all = query(&restarted, json!({}));
        assert_eq!(all["messageCount"], 1);
        assert_eq!(all["messages"][0]["message"], "real");
        assert_eq!(all["monitoredSeconds"], 5.0);
        assert_eq!(all["lastPicture"]["complete"], true);
        assert_eq!(restarted.picture_frames(), history.picture_frames());

        fs::write(dir.join(RECORDS_FILE), "{broken").expect("corrupt");
        let fresh = Arc::new(History::default());
        fresh.persist_in(dir.clone());
        assert_eq!(query(&fresh, json!({}))["messageCount"], 0);
        fs::remove_dir_all(dir).expect("clean up");
    }
}
