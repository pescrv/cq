//! Pictures made from the channels once a pass is over.

/// Share of the received pixels, at each end, that the automatic contrast lets saturate.
const CLIP: f64 = 0.005;
/// Narrowest input range that is stretched to full scale, so that a flat scene stays flat.
const MIN_SPAN: usize = 32;

/// Stretches the received pixels of a channel over the whole grey scale.
///
/// Black marks what was not received: it does not count, and stays black.
fn contrast_table(channel: &[u8]) -> [u8; 256] {
    let mut histogram = [0u64; 256];
    for &pixel in channel {
        histogram[usize::from(pixel)] += 1;
    }
    histogram[0] = 0;
    let total: u64 = histogram.iter().sum();
    let clipped = (total as f64 * CLIP) as u64;
    let percentile = |values: Vec<usize>| {
        let mut seen = 0;
        values
            .into_iter()
            .find(|&v| {
                seen += histogram[v];
                seen > clipped
            })
            .unwrap_or(0)
    };
    let low = percentile((0..256).collect());
    let high = percentile((0..256).rev().collect()).max(low + MIN_SPAN);
    std::array::from_fn(|v| {
        if v == 0 {
            0
        } else {
            (v.saturating_sub(low) * 254 / (high - low) + 1).min(255) as u8
        }
    })
}

/// The "221" false colour picture, as RGB: channel 2 as red and green, channel 1 as blue, each
/// with its own automatic contrast. A pixel missing in either channel is black.
pub fn composite_221(channel1: &[u8], channel2: &[u8]) -> Vec<u8> {
    let (blue, yellow) = (contrast_table(channel1), contrast_table(channel2));
    channel1
        .iter()
        .zip(channel2)
        .flat_map(|(&one, &two)| {
            if one == 0 || two == 0 {
                [0; 3]
            } else {
                let two = yellow[usize::from(two)];
                [two, two, blue[usize::from(one)]]
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_2_is_red_and_green_and_channel_1_blue_each_at_full_contrast() {
        // Two ramps over different ranges, then a pixel missing in one channel.
        let mut one: Vec<u8> = (0..1000).map(|i| 40 + (i / 10) as u8).collect();
        let mut two: Vec<u8> = (0..1000).map(|i| 200 - (i / 10) as u8).collect();
        one.push(0);
        two.push(90);
        let rgb = composite_221(&one, &two);
        assert_eq!(rgb.len(), 3 * 1001);
        assert_eq!(rgb[..3], [255, 255, 1]);
        assert_eq!(rgb[3 * 999..3 * 1000], [1, 1, 255]);
        assert_eq!(rgb[3 * 1000..], [0, 0, 0]);
    }

    #[test]
    fn a_flat_scene_is_not_turned_into_noise() {
        let one: Vec<u8> = (0..1000).map(|i| 100 + (i % 2) as u8).collect();
        let rgb = composite_221(&one, &one);
        assert!(rgb.iter().all(|&v| v < 10), "{:?}", &rgb[..6]);
    }
}
