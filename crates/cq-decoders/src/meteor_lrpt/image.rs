//! MSU-MR pictures: decompression of the image packets and their place in the picture.
//!
//! A packet holds 14 blocks of 8x8 pixels, compressed like a baseline JPEG scan with the example
//! luminance tables of ITU-T T.81 annex K. 14 packets make one line of 1568x8 pixels. The imager
//! transmits three of its six channels, one after the other, and stamps all packets of a line
//! with the same time.

use std::sync::OnceLock;

use cq_protocol::SimgFrame;

use super::{MsuMrPacket, MSU_MR_STRIP_ROWS, MSU_MR_WIDTH};

/// Channels of the imager; channel `n` (from 1) is sent as APID `63 + n`.
pub const MSU_MR_CHANNELS: usize = 6;
/// Pixels of one channel in one line.
pub const STRIP_PIXELS: usize = (MSU_MR_WIDTH * MSU_MR_STRIP_ROWS) as usize;

const BLOCKS: usize = 14;
const WIDTH: usize = MSU_MR_WIDTH as usize;
const SEGMENT_WIDTH: usize = BLOCKS * 8;
/// Time stamp (8), first block (1), table numbers (2), quality marker (2), quality (1).
const HEADER_LEN: usize = 14;

/// Time between lines, measured over 361 lines of Meteor-M N2-4.
const LINE_US: i64 = 1_231_141;
/// Deviation from a whole number of lines accepted in a time stamp.
const LINE_TOLERANCE_US: i64 = LINE_US / 5;
/// A longer interruption ends the picture.
const MAX_GAP_LINES: i64 = 300_000_000 / LINE_US;
const MAX_GAP_S: f64 = 300.0;
/// A line without news for this long is over.
const LINE_TIMEOUT_S: f64 = 3.0;

// -------------------------------------------------------------------------
// Decompression
// -------------------------------------------------------------------------

/// Order in which the coefficients of a block are sent.
const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// T.81 table K.1, row by row.
const LUMINANCE: [u16; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113,
    92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];

/// A Huffman table as T.81 writes it: how many codes there are of each length, and their values.
struct Huffman {
    counts: [u8; 16],
    values: &'static [u8],
}

/// T.81 table K.3.
const DC: Huffman = Huffman {
    counts: [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0],
    values: &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
};

/// T.81 table K.5.
const AC: Huffman = Huffman {
    counts: [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 125],
    values: &[
        0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61,
        0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52,
        0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25,
        0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45,
        0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64,
        0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83,
        0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99,
        0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6,
        0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3,
        0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8,
        0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
    ],
};

/// Reads MSB-first bits; `None` once they run out.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.at / 8)?;
        let bit = byte >> (7 - self.at % 8) & 1;
        self.at += 1;
        Some(u32::from(bit))
    }

    fn symbol(&mut self, table: &Huffman) -> Option<u8> {
        let (mut code, mut first, mut index) = (0u32, 0u32, 0usize);
        for count in table.counts {
            code = code << 1 | self.bit()?;
            first <<= 1;
            let nth = code.checked_sub(first)?;
            if nth < u32::from(count) {
                return table.values.get(index + nth as usize).copied();
            }
            index += usize::from(count);
            first += u32::from(count);
        }
        None
    }

    /// A signed value of `len` bits, where a leading 0 marks the negative ones.
    fn value(&mut self, len: u8) -> Option<i32> {
        let mut value = 0;
        for _ in 0..len {
            value = value << 1 | self.bit()? as i32;
        }
        let negative = len > 0 && value < 1 << (len - 1);
        Some(if negative {
            value - (1 << len) + 1
        } else {
            value
        })
    }
}

/// Quantizer steps for a JPEG quality factor of 1 to 100.
fn quantizer(quality: u8) -> Option<[f32; 64]> {
    let quality = u32::from(quality);
    let scale = match quality {
        1..=49 => 5_000 / quality,
        50..=100 => 200 - 2 * quality,
        _ => return None,
    };
    Some(LUMINANCE.map(|step| ((u32::from(step) * scale + 50) / 100).max(1) as f32))
}

/// Inverse discrete cosine transform of a block stored row by row.
fn inverse_dct(block: &[f32; 64]) -> [f32; 64] {
    static BASIS: OnceLock<[[f32; 8]; 8]> = OnceLock::new();
    let basis = BASIS.get_or_init(|| {
        std::array::from_fn(|x| {
            std::array::from_fn(|u| {
                let scale = if u == 0 { 0.125f64.sqrt() } else { 0.5 };
                let angle = (2 * x + 1) as f64 * u as f64 * std::f64::consts::PI / 16.0;
                (scale * angle.cos()) as f32
            })
        })
    });
    let mut rows = [0.0; 64];
    for (i, out) in rows.iter_mut().enumerate() {
        let (y, x) = (i / 8, i % 8);
        *out = (0..8).map(|u| block[y * 8 + u] * basis[x][u]).sum();
    }
    std::array::from_fn(|i| {
        let (y, x) = (i / 8, i % 8);
        (0..8).map(|v| rows[v * 8 + x] * basis[y][v]).sum()
    })
}

/// One decompressed image packet.
struct Segment {
    /// Microseconds since the day count of the satellite began.
    time_us: i64,
    /// Which fourteenth of the line this is, from the left.
    column: usize,
    /// 112x8 pixels, row by row.
    pixels: [u8; SEGMENT_WIDTH * 8],
}

impl Segment {
    /// Decompresses a packet, or rejects it whole if anything in it is not as it should be.
    fn decode(payload: &[u8]) -> Option<Self> {
        let (header, data) = payload.split_at_checked(HEADER_LEN)?;
        let number = |range: std::ops::Range<usize>| {
            header[range]
                .iter()
                .fold(0i64, |acc, &b| acc << 8 | i64::from(b))
        };
        let (day, ms, us) = (number(0..2), number(2..6), number(6..8));
        let first_block = usize::from(header[8]);
        if ms >= 86_400_000
            || us >= 1_000
            || first_block % BLOCKS != 0
            || first_block >= WIDTH / 8
            || header[9..13] != [0, 0, 0xFF, 0xF0]
        {
            return None;
        }
        let steps = quantizer(header[13])?;
        let mut bits = Bits { data, at: 0 };
        let mut pixels = [0; SEGMENT_WIDTH * 8];
        let mut dc = 0;
        for block in 0..BLOCKS {
            let mut coefficients = [0.0; 64];
            let len = bits.symbol(&DC)?;
            dc += bits.value(len)?;
            coefficients[0] = dc as f32 * steps[0];
            // Beyond the darkest or brightest possible block, give or take a quantizer step.
            if coefficients[0].abs() > 1_024.0 + steps[0] {
                return None;
            }
            let mut k = 1;
            while k < 64 {
                let symbol = bits.symbol(&AC)?;
                let (run, len) = (usize::from(symbol >> 4), symbol & 15);
                if symbol == 0 {
                    break;
                }
                k += run;
                let at = usize::from(*ZIGZAG.get(k)?);
                coefficients[at] = bits.value(len)? as f32 * steps[at];
                k += 1;
            }
            for (i, value) in inverse_dct(&coefficients).into_iter().enumerate() {
                pixels[i / 8 * SEGMENT_WIDTH + block * 8 + i % 8] =
                    (value + 128.0).round().clamp(0.0, 255.0) as u8;
            }
        }
        // Ones fill up the last 16-bit word: anything else left over is not an image.
        let left = data.len() * 8 - bits.at;
        let padded = left < 16 && std::iter::from_fn(|| bits.bit()).all(|bit| bit == 1);
        padded.then_some(Self {
            time_us: (day * 86_400_000 + ms) * 1_000 + us,
            column: first_block / BLOCKS,
            pixels,
        })
    }
}

// -------------------------------------------------------------------------
// Assembly
// -------------------------------------------------------------------------

/// One line of a picture: 8 rows of every channel received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MsuMrLine {
    /// Position in the picture; numbers are skipped where nothing was received.
    pub index: u32,
    /// Time stamp of the satellite: microseconds since its day count began, Moscow time.
    pub time_us: i64,
    /// Image packets received, of 14 per channel.
    pub packets: u32,
    /// Pixels per channel, row by row, black where a packet is missing.
    pub channels: [Option<Vec<u8>>; MSU_MR_CHANNELS],
}

/// What [`MsuMrImager`] reports, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MsuMrOutput {
    Line(MsuMrLine),
    /// The picture is over; the next line starts another.
    End,
}

/// Puts image packets in their place.
///
/// The place follows from the time stamp alone, so it survives any loss of packets and is the
/// same for all channels. Independent of the demodulator, so a picture can outlive one.
#[derive(Debug, Default)]
pub struct MsuMrImager {
    /// Time and index of the latest line of this picture.
    latest: Option<(i64, u32)>,
    open: Option<MsuMrLine>,
    /// Time stamp that did not fit the picture; a second packet with it starts a new one.
    stray: Option<i64>,
    idle_s: f64,
    done: Vec<MsuMrOutput>,
    rejected: u64,
}

impl MsuMrImager {
    /// Adds a packet; ignores those of other instruments. Returns whether it became pixels.
    pub fn push(&mut self, packet: &MsuMrPacket) -> bool {
        if !packet.is_imagery() {
            return false;
        }
        let placed = Segment::decode(&packet.payload)
            .and_then(|segment| Some((self.locate(segment.time_us)?, segment)));
        let Some((index, segment)) = placed else {
            self.rejected += 1;
            return false;
        };
        if self.open.as_ref().is_none_or(|line| line.index != index) {
            self.close_line();
        }
        self.latest = Some((segment.time_us, index));
        self.idle_s = 0.0;
        let line = self.open.get_or_insert_with(|| MsuMrLine {
            index,
            time_us: segment.time_us,
            packets: 0,
            channels: Default::default(),
        });
        line.packets += 1;
        let strip = line.channels[usize::from(packet.apid - 64)]
            .get_or_insert_with(|| vec![0; STRIP_PIXELS]);
        for (to, from) in strip
            .chunks_exact_mut(WIDTH)
            .zip(segment.pixels.chunks_exact(SEGMENT_WIDTH))
        {
            to[segment.column * SEGMENT_WIDTH..][..SEGMENT_WIDTH].copy_from_slice(from);
        }
        true
    }

    /// Line that `time_us` belongs to. A time that does not fit starts a new picture when it is
    /// seen twice, and is not trusted before.
    fn locate(&mut self, time_us: i64) -> Option<u32> {
        let Some((latest_us, latest)) = self.latest else {
            return Some(0);
        };
        let elapsed = time_us - latest_us;
        let lines = (elapsed + LINE_US / 2).div_euclid(LINE_US);
        if (0..=MAX_GAP_LINES).contains(&lines)
            && (elapsed - lines * LINE_US).abs() <= LINE_TOLERANCE_US
        {
            self.stray = None;
            return Some(latest + lines as u32);
        }
        if self.stray.replace(time_us) == Some(time_us) {
            self.finish();
            return Some(0);
        }
        None
    }

    fn close_line(&mut self) {
        self.done.extend(self.open.take().map(MsuMrOutput::Line));
    }

    /// Tells how much signal has gone by, which ends lines and pictures that get no more packets.
    pub fn advance(&mut self, seconds: f64) {
        self.idle_s += seconds;
        if self.idle_s > LINE_TIMEOUT_S {
            self.close_line();
        }
        if self.idle_s > MAX_GAP_S {
            self.finish();
        }
    }

    /// Ends the picture.
    pub fn finish(&mut self) {
        self.close_line();
        if self.latest.take().is_some() {
            self.done.push(MsuMrOutput::End);
        }
        self.stray = None;
    }

    /// Lines completed since the last call.
    pub fn take(&mut self) -> Vec<MsuMrOutput> {
        std::mem::take(&mut self.done)
    }

    /// Index of the latest line of the picture in progress.
    pub fn latest_line(&self) -> Option<u32> {
        self.latest.map(|(_, index)| index)
    }

    /// Image packets that were damaged or had an impossible time.
    pub fn rejected(&self) -> u64 {
        self.rejected
    }
}

// -------------------------------------------------------------------------
// SIMG
// -------------------------------------------------------------------------

/// Lines to wait for a third channel before showing what there is.
const COMPOSITE_WAIT_LINES: usize = 8;

/// Turns lines into RGB strips: the three channels on air as red, green and blue, in order.
///
/// The first strips are held back until the channels are known. Rows without a strip are missing.
#[derive(Debug, Default)]
pub struct SimgComposer {
    /// Channels shown as red, green and blue; empty until known.
    shown: Vec<usize>,
    held: Vec<MsuMrLine>,
    last: Option<SimgFrame>,
    seq: u32,
}

impl SimgComposer {
    /// Strips that `output` completes. The last strip of a picture is repeated with
    /// [`SimgFrame::FLAG_FINAL_TILE`] when the picture ends.
    pub fn push(&mut self, output: MsuMrOutput, timestamp_ms: u64) -> Vec<SimgFrame> {
        let line = match output {
            MsuMrOutput::Line(line) => Some(line),
            MsuMrOutput::End => None,
        };
        let ended = line.is_none();
        self.held.extend(line);
        let on_air = |c: &usize| self.held.iter().any(|l| l.channels[*c].is_some());
        let found: Vec<usize> = (0..MSU_MR_CHANNELS).filter(on_air).collect();
        if self.shown.is_empty()
            && !ended
            && found.len() < 3
            && self.held.len() < COMPOSITE_WAIT_LINES
        {
            return Vec::new();
        }
        for channel in found {
            if self.shown.len() < 3 && !self.shown.contains(&channel) {
                self.shown.push(channel);
            }
        }
        let mut strips: Vec<SimgFrame> = std::mem::take(&mut self.held)
            .iter()
            .map(|line| self.compose(line, timestamp_ms))
            .collect();
        if let Some(strip) = strips.last() {
            self.last = Some(strip.clone());
        }
        if ended {
            self.shown.clear();
            if let Some(mut strip) = self.last.take() {
                strip.flags |= SimgFrame::FLAG_FINAL_TILE;
                strip.timestamp_ms = timestamp_ms;
                strip.seq = self.next_seq();
                strips.push(strip);
            }
        }
        strips
    }

    fn next_seq(&mut self) -> u32 {
        let seq = self.seq;
        self.seq = seq.wrapping_add(1);
        seq
    }

    fn compose(&mut self, line: &MsuMrLine, timestamp_ms: u64) -> SimgFrame {
        let mut pixels = vec![0; STRIP_PIXELS * 3];
        for color in 0..3 {
            // A single channel is shown in grey.
            let shown = if self.shown.len() == 1 { 0 } else { color };
            let strip = self
                .shown
                .get(shown)
                .and_then(|&c| line.channels[c].as_ref());
            for (to, &from) in pixels[color..]
                .iter_mut()
                .step_by(3)
                .zip(strip.into_iter().flatten())
            {
                *to = from;
            }
        }
        SimgFrame {
            width: MSU_MR_WIDTH,
            row_index: line.index * MSU_MR_STRIP_ROWS,
            row_count: MSU_MR_STRIP_ROWS,
            channels: 3,
            flags: 0,
            seq: self.next_seq(),
            timestamp_ms,
            pixels,
        }
    }
}
