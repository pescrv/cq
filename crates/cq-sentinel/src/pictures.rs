//! Saves satellite pictures: one greyscale PNG per channel, and the 221 composite when channels 1
//! and 2 were received, also corrected for the curvature of the Earth and, with a TLE, with
//! coastlines and borders.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use cq_decoders::meteor_lrpt::{
    composite_221, MsuMrLine, MsuMrOutput, Swath, METEOR_ALTITUDE_KM, MSU_MR_WIDTH, STRIP_PIXELS,
};
use cq_engine::Tle;
use serde_json::{json, Value};

use crate::georef::{draw_map, utc_of_line, Track};

/// What the map needs besides the picture.
pub struct MapSource {
    pub tle: Tle,
    /// UTC of the recording, to the day: the satellite's clock has no date.
    pub recorded_unix_s: Option<f64>,
}

/// Seconds from one line (8 rows) to the next.
const LINE_S: f64 = 1.231_141;

/// Collects the lines of a picture and writes it when it is over.
pub struct PictureWriter {
    dir: PathBuf,
    lines: Vec<MsuMrLine>,
    pictures: u32,
    pub map: Option<MapSource>,
    /// What could not be made, and why.
    pub warnings: Vec<String>,
    /// Files written, described for the user.
    pub saved: Vec<Value>,
}

impl PictureWriter {
    pub fn new(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        Ok(Self {
            dir: dir.to_path_buf(),
            lines: Vec::new(),
            pictures: 0,
            map: None,
            warnings: Vec::new(),
            saved: Vec::new(),
        })
    }

    pub fn push(&mut self, output: MsuMrOutput) -> io::Result<()> {
        match output {
            MsuMrOutput::Line(line) => {
                self.lines.push(line);
                Ok(())
            }
            MsuMrOutput::End => self.save(),
        }
    }

    /// Where the satellite was for each row, if a map was asked for and can be made.
    fn track(&mut self, lines: &[MsuMrLine], rows: usize) -> Option<Track> {
        let map = self.map.as_ref()?;
        let Some(recorded) = map.recorded_unix_s else {
            self.warnings.push(
                "no map was drawn: the time of the recording is unknown (set --start-utc)"
                    .to_string(),
            );
            return None;
        };
        // Every line says when the top row was scanned; the middle answer resists a bad stamp.
        let mut starts: Vec<f64> = lines
            .iter()
            .map(|l| utc_of_line(l.time_us, recorded) - f64::from(l.index) * LINE_S)
            .collect();
        starts.sort_by(f64::total_cmp);
        match Track::new(&map.tle, starts[starts.len() / 2], rows) {
            Ok(track) => Some(track),
            Err(why) => {
                self.warnings.push(format!("no map was drawn: {why}"));
                None
            }
        }
    }

    fn save(&mut self) -> io::Result<()> {
        let lines = std::mem::take(&mut self.lines);
        let Some(last) = lines.last() else {
            return Ok(());
        };
        self.pictures += 1;
        // All channels get the same size, so that they can be laid over each other.
        let size = (last.index as usize + 1) * STRIP_PIXELS;
        let height = (size / MSU_MR_WIDTH as usize) as u32;
        let mut channels_12 = [None, None];
        for channel in 0..last.channels.len() {
            let mut pixels = vec![0; size];
            let mut received = 0;
            for line in &lines {
                if let Some(strip) = &line.channels[channel] {
                    pixels[line.index as usize * STRIP_PIXELS..][..STRIP_PIXELS]
                        .copy_from_slice(strip);
                    received += 1;
                }
            }
            if received == 0 {
                continue;
            }
            let path = self
                .dir
                .join(format!("msu-mr-{}-ch{}.png", self.pictures, channel + 1));
            fs::write(&path, encode_png(MSU_MR_WIDTH, height, 1, &pixels)?)?;
            self.saved.push(json!({
                "path": path.display().to_string(),
                "channel": channel + 1,
                "width": MSU_MR_WIDTH,
                "height": height,
                "linesReceived": received,
                "lines": last.index + 1,
            }));
            if let Some(slot) = channels_12.get_mut(channel) {
                *slot = Some(pixels);
            }
        }
        if let [Some(one), Some(two)] = channels_12 {
            let path = self.dir.join(format!("msu-mr-{}-221.png", self.pictures));
            let rgb = composite_221(&one, &two);
            fs::write(&path, encode_png(MSU_MR_WIDTH, height, 3, &rgb)?)?;
            let both = lines
                .iter()
                .filter(|l| l.channels[0].is_some() && l.channels[1].is_some());
            let both_count = both.count();
            self.saved.push(json!({
                "path": path.display().to_string(),
                "composite": "221",
                "width": MSU_MR_WIDTH,
                "height": height,
                "linesReceived": both_count,
                "lines": last.index + 1,
            }));

            let track = self.track(&lines, height as usize);
            let altitude = track
                .as_ref()
                .map_or(METEOR_ALTITUDE_KM, Track::altitude_km);
            let swath = Swath::new(altitude);
            let width = swath.corrected_width() as u32;
            let mut corrected = swath.correct(&rgb, 3);
            let mut save = |suffix: &str, geometry: &str, picture: &[u8]| {
                let path = self
                    .dir
                    .join(format!("msu-mr-{}-221-{suffix}.png", self.pictures));
                fs::write(&path, encode_png(width, height, 3, picture)?)?;
                self.saved.push(json!({
                    "path": path.display().to_string(),
                    "composite": "221",
                    "geometry": geometry,
                    "width": width,
                    "height": height,
                    "linesReceived": both_count,
                    "lines": last.index + 1,
                }));
                io::Result::Ok(())
            };
            save("corrected", "earth-curvature corrected", &corrected)?;
            if let Some(track) = track {
                if draw_map(&mut corrected, swath, &track) > 0 {
                    save("map", "corrected, with coastlines and borders", &corrected)?;
                } else {
                    self.warnings.push(
                        "no map was drawn: no coastline or border falls on the picture \
                         (check that the TLE and the time are those of this pass)"
                            .to_string(),
                    );
                }
            }
        }
        Ok(())
    }
}

/// An 8-bit greyscale (1 channel) or RGB (3) PNG, not compressed: that needs no dependency.
pub(crate) fn encode_png(
    width: u32,
    height: u32,
    channels: u8,
    pixels: &[u8],
) -> io::Result<Vec<u8>> {
    let mut raw = Vec::with_capacity(pixels.len() + height as usize);
    for row in pixels.chunks_exact(width as usize * usize::from(channels)) {
        raw.push(0); // no row filter
        raw.extend(row);
    }
    // zlib container around stored deflate blocks.
    let mut zlib = vec![0x78, 0x01];
    let mut blocks = raw.chunks(0xFFFF).peekable();
    while let Some(block) = blocks.next() {
        let len = block.len() as u16;
        zlib.push(u8::from(blocks.peek().is_none()));
        zlib.extend(len.to_le_bytes());
        zlib.extend((!len).to_le_bytes());
        zlib.extend(block);
    }
    let (a, b) = raw.iter().fold((1u32, 0u32), |(a, b), &byte| {
        let a = (a + u32::from(byte)) % 65_521;
        (a, (b + a) % 65_521)
    });
    zlib.extend((b << 16 | a).to_be_bytes());

    let mut header = Vec::new();
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    header.extend([8, if channels == 3 { 2 } else { 0 }, 0, 0, 0]);

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in [(b"IHDR", header), (b"IDAT", zlib), (b"IEND", Vec::new())] {
        let len = u32::try_from(data.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "picture too large"))?;
        png.write_all(&len.to_be_bytes())?;
        let start = png.len();
        png.extend(kind);
        png.extend(data);
        let crc = crc32(&png[start..]);
        png.extend(crc.to_be_bytes());
    }
    Ok(png)
}

fn crc32(data: &[u8]) -> u32 {
    let table: [u32; 256] = std::array::from_fn(|n| {
        (0..8).fold(n as u32, |c, _| {
            if c & 1 == 1 {
                c >> 1 ^ 0xEDB8_8320
            } else {
                c >> 1
            }
        })
    });
    !data.iter().fold(!0u32, |c, &byte| {
        table[usize::from(c as u8 ^ byte)] ^ c >> 8
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_checksums_match_the_published_values() {
        // Check value of CRC-32/ISO-HDLC, and the CRC every PNG ends with.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
        let png = encode_png(3, 2, 1, &[1, 2, 3, 4, 5, 6]).expect("png");
        // Stored deflate block, then Adler-32 of the filtered rows.
        let rows = [0, 1, 2, 3, 0, 4, 5, 6];
        let at = png.windows(8).position(|w| w == rows).expect("rows");
        assert_eq!(png[at - 5..at], [1, 8, 0, 0xF7, 0xFF]);
        // Python: zlib.adler32(bytes([0, 1, 2, 3, 0, 4, 5, 6]))
        assert_eq!(png[at + 8..at + 12], 0x0046_0016u32.to_be_bytes());
    }

    #[test]
    fn channels_1_and_2_also_give_a_colour_composite() {
        let dir = std::env::temp_dir().join(format!("cq-composite-{}", std::process::id()));
        let mut writer = PictureWriter::new(&dir).expect("dir");
        let mut channels: [Option<Vec<u8>>; 6] = Default::default();
        channels[0] = Some((0..STRIP_PIXELS).map(|i| 10 + (i % 100) as u8).collect());
        channels[1] = Some((0..STRIP_PIXELS).map(|i| 10 + (i % 100) as u8).collect());
        writer
            .push(MsuMrOutput::Line(MsuMrLine {
                index: 0,
                time_us: 0,
                packets: 28,
                channels,
            }))
            .expect("line");
        writer.push(MsuMrOutput::End).expect("end");
        let composite = &writer.saved[2];
        assert_eq!(composite["composite"], "221");
        let file = fs::read(composite["path"].as_str().expect("path")).expect("file");
        // IHDR: width, height, 8 bits, colour type RGB.
        assert_eq!(file[16..24], [0, 0, 6, 32, 0, 0, 0, 8]);
        assert_eq!(file[24..26], [8, 2]);
        fs::remove_dir_all(dir).expect("clean up");
    }

    #[test]
    fn a_map_needs_the_time_of_the_recording_and_a_tle_of_those_days() {
        const TLE: &str = "METEOR-M2 4
1 59051U 24039A   26357.19117347 -.00000032  00000+0  53053-5 0  9990
2 59051  98.7301 314.3654 0006936 352.2989   7.8081 14.22446726146135";
        let dir = std::env::temp_dir().join(format!("cq-map-{}", std::process::id()));
        let tle = Tle::parse(TLE).expect("tle");
        // 2026-12-26T13:48:24Z, a pass over western Europe.
        let pass = 1_798_292_904.0;
        let run = |recorded: Option<f64>| {
            let mut writer = PictureWriter::new(&dir).expect("dir");
            writer.map = Some(MapSource {
                tle: tle.clone(),
                recorded_unix_s: recorded,
            });
            for index in 0..60 {
                let mut channels: [Option<Vec<u8>>; 6] = Default::default();
                channels[0] = Some(vec![100; STRIP_PIXELS]);
                channels[1] = Some(vec![100; STRIP_PIXELS]);
                let stamp = (49_704.856 + f64::from(index) * LINE_S) * 1e6;
                writer
                    .push(MsuMrOutput::Line(MsuMrLine {
                        index,
                        time_us: stamp as i64,
                        packets: 28,
                        channels,
                    }))
                    .expect("line");
            }
            writer.push(MsuMrOutput::End).expect("end");
            let mapped = writer
                .saved
                .iter()
                .any(|s| s["path"].as_str().is_some_and(|p| p.ends_with("-map.png")));
            (mapped, writer.warnings.join("; "))
        };
        assert_eq!(run(Some(pass)), (true, String::new()));
        let (mapped, why) = run(None);
        assert!(!mapped && why.contains("--start-utc"), "{why}");
        let (mapped, why) = run(Some(pass + 40.0 * 86_400.0));
        assert!(!mapped && why.contains("days away"), "{why}");
        fs::remove_dir_all(dir).expect("clean up");
    }

    #[test]
    fn a_picture_becomes_one_file_per_channel_with_gaps_in_black() {
        let dir = std::env::temp_dir().join(format!("cq-pictures-{}", std::process::id()));
        let mut writer = PictureWriter::new(&dir).expect("dir");
        for (index, channel) in [(0, 0), (2, 3)] {
            let mut channels: [Option<Vec<u8>>; 6] = Default::default();
            channels[channel] = Some(vec![200; STRIP_PIXELS]);
            let line = MsuMrLine {
                index,
                time_us: 0,
                packets: 14,
                channels,
            };
            writer.push(MsuMrOutput::Line(line)).expect("line");
        }
        assert_eq!(writer.saved.len(), 0);
        writer.push(MsuMrOutput::End).expect("end");
        writer.push(MsuMrOutput::End).expect("nothing to save");
        assert_eq!(writer.saved.len(), 2);
        for (saved, (channel, line)) in writer.saved.iter().zip([(1, 0), (4, 2)]) {
            assert_eq!(saved["channel"], channel);
            assert_eq!(saved["height"], 24);
            let mut expected = vec![0; 3 * STRIP_PIXELS];
            expected[line * STRIP_PIXELS..][..STRIP_PIXELS].fill(200);
            let file = fs::read(saved["path"].as_str().expect("path")).expect("file");
            let png = encode_png(MSU_MR_WIDTH, 24, 1, &expected).expect("png");
            assert!(file == png, "channel {channel}");
        }
        fs::remove_dir_all(dir).expect("clean up");
    }
}
