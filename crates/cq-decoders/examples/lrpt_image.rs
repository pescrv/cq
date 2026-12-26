//! Turns a file of derandomized CADUs, as `SatDump` writes them, into one PGM per channel.
//!
//! `lrpt_image <file.cadu> <output prefix>`

use cq_decoders::meteor_lrpt::{
    CaduFrame, MsuMrDemux, MsuMrImager, MsuMrOutput, RsFrameStats, CADU_LEN, MSU_MR_CHANNELS,
    MSU_MR_WIDTH, STRIP_PIXELS, VCDU_LEN,
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [file, prefix] = args.as_slice() else {
        eprintln!("usage: lrpt_image <file.cadu> <output prefix>");
        std::process::exit(2);
    };
    let cadus = std::fs::read(file).expect("read input");
    let (mut demux, mut imager) = (MsuMrDemux::new(), MsuMrImager::default());
    let mut packets = 0;
    for cadu in cadus.chunks_exact(CADU_LEN) {
        let vcdu: [u8; VCDU_LEN] = cadu[4..4 + VCDU_LEN].try_into().expect("VCDU");
        for packet in demux.push_cadu(&CaduFrame::from_vcdu(&vcdu, RsFrameStats::default())) {
            packets += u32::from(imager.push(&packet));
        }
    }
    imager.finish();
    let mut pictures: Vec<[Vec<u8>; MSU_MR_CHANNELS]> = vec![Default::default()];
    for output in imager.take() {
        let MsuMrOutput::Line(line) = output else {
            pictures.push(Default::default());
            continue;
        };
        let channels = pictures.last_mut().expect("picture");
        for (picture, strip) in channels.iter_mut().zip(line.channels) {
            if let Some(strip) = strip {
                picture.resize(line.index as usize * STRIP_PIXELS, 0);
                picture.extend(strip);
            }
        }
    }
    println!("{packets} packets placed, {} rejected", imager.rejected());
    for (n, channels) in pictures.iter().enumerate() {
        for (c, picture) in channels.iter().enumerate().filter(|(_, p)| !p.is_empty()) {
            let path = format!("{prefix}{}-ch{}.pgm", n + 1, c + 1);
            let height = picture.len() / MSU_MR_WIDTH as usize;
            let mut pgm = format!("P5 {MSU_MR_WIDTH} {height} 255\n").into_bytes();
            pgm.extend(picture);
            std::fs::write(&path, pgm).expect("write");
            println!("{path}: {height} rows");
        }
    }
}
