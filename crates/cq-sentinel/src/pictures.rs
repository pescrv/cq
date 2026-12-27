//! Saves satellite pictures: one greyscale PNG per channel, and the 221 composite when channels 1
//! and 2 were received, also corrected for the curvature of the Earth.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use cq_decoders::meteor_lrpt::{
    composite_221, MsuMrLine, MsuMrOutput, Swath, METEOR_ALTITUDE_KM, MSU_MR_WIDTH, STRIP_PIXELS,
};
use serde_json::{json, Value};

/// Collects the lines of a picture and writes it when it is over.
pub struct PictureWriter {
    dir: PathBuf,
    lines: Vec<MsuMrLine>,
    pictures: u32,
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
            self.saved.push(json!({
                "path": path.display().to_string(),
                "composite": "221",
                "width": MSU_MR_WIDTH,
                "height": height,
                "linesReceived": both.clone().count(),
                "lines": last.index + 1,
            }));

            let swath = Swath::new(METEOR_ALTITUDE_KM);
            let width = swath.corrected_width() as u32;
            let path = self
                .dir
                .join(format!("msu-mr-{}-221-corrected.png", self.pictures));
            let corrected = swath.correct(&rgb, 3);
            fs::write(&path, encode_png(width, height, 3, &corrected)?)?;
            self.saved.push(json!({
                "path": path.display().to_string(),
                "composite": "221",
                "geometry": "earth-curvature corrected",
                "width": width,
                "height": height,
                "linesReceived": both.count(),
                "lines": last.index + 1,
            }));
        }
        Ok(())
    }
}

/// An 8-bit greyscale (1 channel) or RGB (3) PNG, not compressed: that needs no dependency.
fn encode_png(width: u32, height: u32, channels: u8, pixels: &[u8]) -> io::Result<Vec<u8>> {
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
    fn a_picture_becomes_one_file_per_channel_with_gaps_in_black() {
        let dir = std::env::temp_dir().join(format!("cq-pictures-{}", std::process::id()));
        let mut writer = PictureWriter::new(&dir).expect("dir");
        for (index, channel) in [(0, 0), (2, 3)] {
            let mut channels: [Option<Vec<u8>>; 6] = Default::default();
            channels[channel] = Some(vec![200; STRIP_PIXELS]);
            let line = MsuMrLine {
                index,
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
