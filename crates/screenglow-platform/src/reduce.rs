//! Reduction of captured data to what the engine needs, independent of the capture interface.

use screenglow_core::audio::AudioBlock;
use screenglow_core::engine::backend::{CAPTURE_BYTES, CAPTURE_HEIGHT, CAPTURE_WIDTH};

/// A BGRA picture in memory.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Bgra<'a> {
    pub(crate) bytes: &'a [u8],
    pub(crate) width: usize,
    pub(crate) height: usize,
    /// Bytes from one row to the next, which may be more than the pixels need.
    pub(crate) pitch: usize,
}

/// The source pixels that one of `parts` equal cells covers; at least one.
fn cell(index: usize, parts: usize, length: usize) -> std::ops::Range<usize> {
    let start = index * length / parts;
    let end = ((index + 1) * length / parts).max(start + 1);
    start..end.min(length.max(1))
}

/// Averages the picture into a frame of [`CAPTURE_BYTES`]. Returns `false` if one of the buffers is too
/// short for its size.
pub(crate) fn reduce_bgra(picture: Bgra<'_>, rgb: &mut [u8]) -> bool {
    let Bgra {
        bytes,
        width,
        height,
        pitch,
    } = picture;
    let needed = height.saturating_sub(1) * pitch + width * 4;
    if width == 0 || height == 0 || pitch < width * 4 || bytes.len() < needed || rgb.len() != CAPTURE_BYTES {
        return false;
    }
    for (index, target) in rgb.chunks_exact_mut(3).enumerate() {
        let columns = cell(index % CAPTURE_WIDTH, CAPTURE_WIDTH, width);
        let rows = cell(index / CAPTURE_WIDTH, CAPTURE_HEIGHT, height);
        let count = u32::try_from(columns.len() * rows.len())
            .unwrap_or(u32::MAX)
            .max(1);
        let mut sums = [0_u32; 3];
        for row in rows {
            let line = &bytes[row * pitch + columns.start * 4..row * pitch + columns.end * 4];
            for pixel in line.chunks_exact(4) {
                for (sum, channel) in sums.iter_mut().zip([pixel[2], pixel[1], pixel[0]]) {
                    *sum += u32::from(channel);
                }
            }
        }
        for (channel, sum) in target.iter_mut().zip(sums) {
            *channel = u8::try_from((sum + count / 2) / count).unwrap_or(u8::MAX);
        }
    }
    true
}

/// How the channels of a sound buffer are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Layout {
    /// Sample by sample: left, right, left, right …
    Interleaved,
    /// One channel after the other.
    Planar,
}

/// Splits 32-bit float sound into blocks of 10 ms, the length the onset detection is tuned to. A
/// shorter rest becomes a block of its own.
pub(crate) fn float_blocks(samples: &[f32], channels: usize, rate: f64, layout: Layout) -> Vec<AudioBlock> {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a positive rate of some thousand samples per second"
    )]
    let length = ((rate / 100.0).round() as usize).max(1);
    let frames = samples.len() / channels.max(1);
    if channels == 0 || frames == 0 || rate <= 0.0 {
        return Vec::new();
    }
    (0..frames)
        .step_by(length)
        .map(|start| {
            let end = (start + length).min(frames);
            let mut squares = 0.0_f64;
            let mut peak = 0.0_f64;
            let mut add = |part: &[f32]| {
                for sample in part {
                    let sample = f64::from(*sample);
                    squares += sample * sample;
                    peak = peak.max(sample.abs());
                }
            };
            match layout {
                Layout::Interleaved => add(&samples[start * channels..end * channels]),
                Layout::Planar => {
                    for channel in 0..channels {
                        add(&samples[channel * frames + start..channel * frames + end]);
                    }
                }
            }
            AudioBlock {
                rms: (squares / ((end - start) * channels) as f64).sqrt().min(1.0),
                peak: peak.min(1.0),
                seconds: (end - start) as f64 / rate,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(
        width: usize,
        height: usize,
        pitch: usize,
        color: impl Fn(usize, usize) -> [u8; 3],
    ) -> Vec<u8> {
        let mut bytes = vec![0xEE; height * pitch];
        for y in 0..height {
            for x in 0..width {
                let [red, green, blue] = color(x, y);
                bytes[y * pitch + x * 4..][..4].copy_from_slice(&[blue, green, red, 7]);
            }
        }
        bytes
    }

    fn reduced(bytes: &[u8], width: usize, height: usize, pitch: usize) -> Option<Vec<u8>> {
        let mut rgb = vec![0; CAPTURE_BYTES];
        let picture = Bgra {
            bytes,
            width,
            height,
            pitch,
        };
        reduce_bgra(picture, &mut rgb).then_some(rgb)
    }

    #[test]
    fn every_capture_pixel_is_the_mean_of_its_cell() {
        // Four times the capture size, with padding after each row.
        let (width, height, pitch) = (512, 288, 512 * 4 + 64);
        let bytes = picture(width, height, pitch, |x, y| {
            [
                if x % 4 < 2 { 100 } else { 200 },
                if y < 144 { 255 } else { 0 },
                30,
            ]
        });
        let rgb = reduced(&bytes, width, height, pitch).expect("a complete picture");
        assert_eq!(rgb[..3], [150, 255, 30]);
        assert_eq!(rgb[CAPTURE_BYTES - 3..], [150, 0, 30]);
    }

    #[test]
    fn other_sizes_are_covered_completely() {
        for (width, height) in [(128, 72), (1, 1), (100, 50), (1917, 1081)] {
            let bytes = picture(width, height, width * 4, |_, _| [1, 2, 3]);
            let rgb = reduced(&bytes, width, height, width * 4).expect("a complete picture");
            assert!(
                rgb.chunks_exact(3).all(|pixel| pixel == [1, 2, 3]),
                "{width}×{height}"
            );
        }
    }

    #[test]
    fn a_short_buffer_is_refused() {
        let bytes = picture(16, 16, 64, |_, _| [0; 3]);
        assert!(reduced(&bytes[..bytes.len() - 1], 16, 16, 64).is_none());
        assert!(reduced(&bytes, 16, 16, 60).is_none());
        assert!(reduced(&[], 0, 0, 0).is_none());
    }

    #[test]
    fn sound_is_split_into_blocks_of_ten_milliseconds() {
        // 25 ms of stereo: the left channel silent, the right one at half level.
        let frames = 1200;
        let mut planar = vec![0.0; frames];
        planar.extend(vec![-0.5; frames]);
        let interleaved: Vec<f32> = (0..frames).flat_map(|_| [0.0, -0.5]).collect();
        let blocks = float_blocks(&planar, 2, 48_000.0, Layout::Planar);
        assert_eq!(
            blocks,
            float_blocks(&interleaved, 2, 48_000.0, Layout::Interleaved)
        );
        assert_eq!(blocks.len(), 3);
        assert_eq!((blocks[0].seconds, blocks[2].seconds), (0.01, 0.005));
        assert_eq!(blocks[0].peak, 0.5);
        assert!((blocks[0].rms - 0.125_f64.sqrt()).abs() < 1e-9);
        assert!(float_blocks(&[], 2, 48_000.0, Layout::Planar).is_empty());
    }
}
