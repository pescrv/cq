//! Pictures from packets of a real satellite, checked against the pixels `SatDump` made of them.
//!
//! Where the data comes from: `fixtures/meteor/README.md`.

use cq_decoders::meteor_lrpt::{
    ccsds_derandomize_inplace, conv_encode_bytes, nrzm_encode_bytes, oqpsk_modulate_symbols,
    CaduFrame, MeteorLrptDecoder, MsuMrDemux, MsuMrImager, MsuMrLine, MsuMrOutput, MsuMrPacket,
    RsFrameStats, SimgComposer, CADU_LEN, RRC_ALPHA, STRIP_PIXELS, VCDU_LEN,
};
use cq_decoders::{DecoderRegistry, StreamingDecoder};
use cq_protocol::SimgFrame;

const CADUS: &[u8] = include_bytes!("fixtures/meteor/n2-4_lines.cadu");
const SATDUMP: &[u8] = include_bytes!("fixtures/meteor/n2-4_lines_satdump.grey");
/// The imager channels in the fixture, as indices from 0, in the order they are sent.
const ON_AIR: [usize; 3] = [0, 1, 3];
/// Pixels of a packet in one row.
const PACKET_WIDTH: usize = 112;

/// The packets of the frames that `keep` accepts.
fn packets(keep: impl Fn(usize) -> bool) -> Vec<MsuMrPacket> {
    let mut demux = MsuMrDemux::new();
    CADUS
        .chunks_exact(CADU_LEN)
        .enumerate()
        .filter(|(n, _)| keep(*n))
        .flat_map(|(_, cadu)| {
            let vcdu: [u8; VCDU_LEN] = cadu[4..4 + VCDU_LEN].try_into().expect("VCDU");
            demux.push_cadu(&CaduFrame::from_vcdu(&vcdu, RsFrameStats::default()))
        })
        .collect()
}

fn image_packets() -> Vec<MsuMrPacket> {
    packets(|_| true)
        .into_iter()
        .filter(MsuMrPacket::is_imagery)
        .collect()
}

fn time_stamp(packet: &MsuMrPacket) -> &[u8] {
    &packet.payload[..8]
}

/// Packets by line; the second and third are complete.
fn by_line() -> Vec<Vec<MsuMrPacket>> {
    let lines: Vec<_> = image_packets()
        .chunk_by(|a, b| time_stamp(a) == time_stamp(b))
        .map(<[_]>::to_vec)
        .collect();
    assert_eq!((lines[1].len(), lines[2].len()), (42, 42));
    lines
}

fn picture<'a>(packets: impl IntoIterator<Item = &'a MsuMrPacket>) -> Vec<MsuMrOutput> {
    let mut imager = MsuMrImager::default();
    for packet in packets {
        imager.push(packet);
    }
    imager.finish();
    imager.take()
}

fn lines(outputs: &[MsuMrOutput]) -> Vec<&MsuMrLine> {
    outputs
        .iter()
        .filter_map(|o| match o {
            MsuMrOutput::Line(line) => Some(line),
            MsuMrOutput::End => None,
        })
        .collect()
}

/// What `SatDump` made of complete line `n` (0 or 1), for the `channel`th channel on air.
fn reference(n: usize, channel: usize) -> &'static [u8] {
    &SATDUMP[(channel * 2 + n) * STRIP_PIXELS..][..STRIP_PIXELS]
}

/// Which of the 14 packets of a strip show anything.
fn visible(strip: &[u8]) -> [bool; 14] {
    std::array::from_fn(|k| {
        strip
            .chunks_exact(PACKET_WIDTH)
            .skip(k)
            .step_by(14)
            .any(|row| row.iter().any(|&p| p != 0))
    })
}

#[test]
fn pixels_match_satdump() {
    let outputs = picture(&image_packets());
    assert_eq!(outputs.last(), Some(&MsuMrOutput::End));
    let lines = lines(&outputs);
    let indices: Vec<u32> = lines.iter().map(|l| l.index).collect();
    assert_eq!(indices[..3], [0, 1, 2]);
    for (n, line) in lines[1..3].iter().enumerate() {
        assert_eq!(line.packets, 42);
        for (nth, &channel) in ON_AIR.iter().enumerate() {
            let strip = line.channels[channel].as_ref().expect("channel");
            let expected = reference(n, nth);
            assert!(visible(expected).iter().all(|&v| v));
            // SatDump computes in integers, so a rounding may differ.
            let worst = strip
                .iter()
                .zip(expected)
                .map(|(a, b)| a.abs_diff(*b))
                .max();
            assert!(worst <= Some(1), "line {n} channel {channel}: {worst:?}");
        }
        let others = (0..6).filter(|c| !ON_AIR.contains(c));
        assert!(others.into_iter().all(|c| line.channels[c].is_none()));
    }
}

#[test]
fn lost_frames_leave_black_where_they_belong() {
    let complete = picture(&image_packets());
    let complete = lines(&complete);
    let mut lost_packets = 0;
    for start in 0..CADUS.len() / CADU_LEN - 3 {
        let received = packets(|n| !(start..start + 3).contains(&n));
        let outputs = picture(&received);
        for line in lines(&outputs) {
            // A first line lost whole shifts the numbers: the picture starts with what there is.
            let shift = u32::from(
                time_stamp(received.iter().find(|p| p.is_imagery()).expect("image"))
                    != time_stamp(&image_packets()[0]),
            );
            let expected = complete[(line.index + shift) as usize];
            for (strip, expected) in line.channels.iter().zip(&expected.channels) {
                let Some(strip) = strip else { continue };
                let expected = expected.as_ref().expect("channel");
                let shown = visible(strip);
                lost_packets += shown.iter().filter(|v| !**v).count();
                for (at, (a, b)) in strip.iter().zip(expected).enumerate() {
                    let wanted = if shown[at / PACKET_WIDTH % 14] { *b } else { 0 };
                    assert_eq!(*a, wanted, "frames {start}..+3 lost, line {}", line.index);
                }
            }
        }
    }
    assert!(lost_packets > 100, "{lost_packets}");
}

#[test]
fn a_lost_line_keeps_its_place_empty() {
    let by_line = by_line();
    let outputs = picture(by_line[0].iter().chain(&by_line[2]));
    let indices: Vec<u32> = lines(&outputs).iter().map(|l| l.index).collect();
    assert_eq!(indices, [0, 2]);
}

/// Shifts the time stamp of a packet.
fn later(packet: &MsuMrPacket, ms: i64) -> MsuMrPacket {
    let mut packet = packet.clone();
    let field = &mut packet.payload[2..6];
    let time = i64::from(u32::from_be_bytes(field.try_into().expect("time"))) + ms;
    field.copy_from_slice(&(time as u32).to_be_bytes());
    packet
}

#[test]
fn position_follows_the_clock_over_long_gaps_and_new_passes_start_new_pictures() {
    let line = &by_line()[1];
    let mut imager = MsuMrImager::default();
    assert!(imager.push(&line[0]));
    // 200 lines of 1231.141 ms.
    assert!(imager.push(&later(&line[1], 246_228)));
    // A single packet from elsewhere is not believed, nor does it disturb.
    for ms in [246_228 + 600, -5_000, 3_000_000] {
        assert!(!imager.push(&later(&line[2], ms)));
    }
    assert!(imager.push(&later(&line[2], 246_228)));
    assert_eq!(imager.rejected(), 3);
    // Two that agree are another pass.
    assert!(!imager.push(&later(&line[0], 6_000_000)));
    assert!(imager.push(&later(&line[1], 6_000_000)));
    imager.finish();
    let outputs = imager.take();
    let summary: Vec<_> = outputs
        .iter()
        .map(|o| match o {
            MsuMrOutput::Line(l) => Some((l.index, l.packets)),
            MsuMrOutput::End => None,
        })
        .collect();
    assert_eq!(
        summary,
        [Some((0, 1)), Some((200, 2)), None, Some((0, 1)), None]
    );
}

#[test]
fn lines_and_pictures_end_when_the_signal_does() {
    let mut imager = MsuMrImager::default();
    for packet in &by_line()[1] {
        imager.push(packet);
    }
    imager.advance(1.0);
    assert_eq!(imager.take(), []);
    imager.advance(3.0);
    assert_eq!(lines(&imager.take()).len(), 1);
    imager.advance(290.0);
    assert_eq!(imager.take(), []);
    imager.advance(10.0);
    assert_eq!(imager.take(), [MsuMrOutput::End]);
    imager.advance(1_000.0);
    imager.finish();
    assert_eq!(imager.take(), []);
}

#[test]
fn a_picture_goes_on_in_another_decoder() {
    let mut cadus = CADUS.to_vec();
    for cadu in cadus.chunks_exact_mut(CADU_LEN) {
        ccsds_derandomize_inplace((&mut cadu[4..]).try_into().expect("payload"));
    }
    let symbols: Vec<(f32, f32)> = conv_encode_bytes(&nrzm_encode_bytes(&cadus), false, 64)
        .into_iter()
        .map(|(i, q)| (f32::from(i.signum()), f32::from(q.signum())))
        .collect();
    let iq = oqpsk_modulate_symbols(&symbols, 4, RRC_ALPHA);
    let spec = DecoderRegistry.get("meteor-lrpt").expect("spec");
    let run = |decoder: &mut MeteorLrptDecoder, iq: &[f32]| {
        for block in iq.chunks(30_000) {
            decoder.push_audio_or_iq(block, 288_000);
        }
        decoder.flush_events();
    };
    let (mut before, mut after) = (
        MeteorLrptDecoder::new(spec.clone()),
        MeteorLrptDecoder::new(spec.clone()),
    );
    // A tenth of a second is lost in the middle of the third line.
    let half = iq.len() / 4 * 2;
    run(&mut before, &iq[..half]);
    let mut imager = MsuMrImager::default();
    before.swap_imager(&mut imager);
    after.swap_imager(&mut imager);
    run(&mut after, &iq[half + 57_600..]);
    after.swap_imager(&mut imager);
    imager.finish();
    let mut outputs = before.take_image();
    outputs.extend(after.take_image());
    outputs.extend(imager.take());
    let shown: Vec<_> = lines(&outputs)
        .iter()
        .map(|l| (l.index, l.packets == 42))
        .collect();
    assert_eq!(shown, [(0, false), (1, true), (2, false), (3, false)]);
    assert_eq!(
        outputs.iter().filter(|o| **o == MsuMrOutput::End).count(),
        1
    );
}

/// xorshift64*
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % n
    }
}

#[test]
fn garbage_makes_no_pixels() {
    let good = image_packets();
    let mut random = Random(7);
    let mut imager = MsuMrImager::default();
    let mut accepted = 0;
    for n in 0..20_000 {
        let mut packet = good[n % good.len()].clone();
        // Everything random, or a plausible header in front of random data.
        let from = if n % 2 == 0 { 0 } else { 14 };
        for byte in &mut packet.payload[from..] {
            *byte = random.below(256) as u8;
        }
        // Any length, including none.
        packet.payload.truncate(random.below(600));
        let pixels = imager.push(&packet);
        assert!(!pixels || from > 0, "{packet:?}");
        accepted += u32::from(pixels);
    }
    // Most bits mean something in a Huffman code: behind a genuine header, 2 of these 10,000
    // pass. Reed-Solomon is what keeps such packets away.
    assert!(accepted <= 2, "{accepted}");
}

#[test]
fn damaged_headers_and_cut_packets_are_rejected() {
    let good = image_packets();
    let mut imager = MsuMrImager::default();
    for packet in &good {
        let mut damaged = Vec::new();
        for (at, value) in [
            (2, 0xFF), // time of day
            (6, 0xFF), // microseconds
            (8, 1),    // not the first block of a packet
            (8, 196),  // beyond the edge
            (9, 1),    // unknown quantizer table
            (10, 0x11),
            (11, 0),
            (13, 0),
            (13, 101),
        ] {
            let mut bad = packet.clone();
            bad.payload[at] = value;
            damaged.push(bad);
        }
        let mut cut = packet.clone();
        cut.payload.truncate(packet.payload.len() - 4);
        damaged.push(cut);
        let mut long = packet.clone();
        long.payload.extend([0; 4]);
        damaged.push(long);
        for bad in &damaged {
            assert!(!imager.push(bad), "{bad:?}");
        }
    }
    imager.finish();
    assert_eq!(imager.take(), []);
}

#[test]
fn flipped_bits_never_panic() {
    let good = image_packets();
    let mut random = Random(9);
    let mut imager = MsuMrImager::default();
    for n in 0..20_000 {
        let mut packet = good[n % good.len()].clone();
        for _ in 0..=random.below(4) {
            let at = random.below(packet.payload.len());
            packet.payload[at] ^= 1 << random.below(8);
        }
        imager.push(&packet);
        imager.take();
    }
}

#[test]
fn strips_show_the_three_channels_as_rgb() {
    let mut composer = SimgComposer::default();
    let strips: Vec<SimgFrame> = picture(&image_packets())
        .into_iter()
        .flat_map(|o| composer.push(o, 5))
        .collect();
    let count = strips.len();
    let numbers: Vec<u32> = strips.iter().map(|s| s.seq).collect();
    assert_eq!(numbers, (0..count as u32).collect::<Vec<_>>());
    let strip = SimgFrame::decode(&strips[1].encode().expect("encode")).expect("decode");
    assert_eq!((strip.width, strip.row_index), (1568, 8));
    assert_eq!((strip.row_count, strip.channels, strip.flags), (8, 3, 0));
    for (nth, _) in ON_AIR.iter().enumerate() {
        let color = strip.pixels.iter().skip(nth).step_by(3);
        assert!(color
            .zip(reference(0, nth))
            .all(|(a, b)| a.abs_diff(*b) <= 1));
    }
    // The end repeats the last strip with the flag.
    let (last, before) = (&strips[count - 1], &strips[count - 2]);
    assert_eq!(last.flags, SimgFrame::FLAG_FINAL_TILE);
    assert_eq!(last.row_index, before.row_index);
    assert_eq!(last.pixels, before.pixels);
    assert!(strips[..count - 1].iter().all(|s| s.flags == 0));
}

#[test]
fn a_single_channel_is_shown_in_grey_after_waiting_for_others() {
    let line: Vec<_> = by_line()[1][..14].to_vec();
    let mut imager = MsuMrImager::default();
    let mut composer = SimgComposer::default();
    let mut sent = Vec::new();
    for n in 0..10i64 {
        for packet in &line {
            assert!(imager.push(&later(packet, n * 1_231)));
        }
        imager.advance(4.0);
        let strips: Vec<_> = imager
            .take()
            .into_iter()
            .flat_map(|o| composer.push(o, 0))
            .collect();
        sent.push(strips.len());
        for strip in strips {
            assert!(strip
                .pixels
                .chunks_exact(3)
                .all(|p| p[0] == p[1] && p[1] == p[2]));
        }
    }
    assert_eq!(sent, [0, 0, 0, 0, 0, 0, 0, 8, 1, 1]);
}
