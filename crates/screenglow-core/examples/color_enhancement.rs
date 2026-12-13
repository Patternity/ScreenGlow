//! Reruns the color research scenes through the integrated production path: the production
//! sampler and crop, Selective Accents on the palette (natural ambient cells), the Shadow
//! Depth curve on each tap's screen color, and the same nine Physical projection taps.
//! Writes `points.csv`, `motion.csv` and `timing.csv` to the given directory. The baselines
//! from `color_research` stay in `docs/results/color-perception`.
use std::fmt::Write as _;
use std::hint::black_box;
use std::time::Instant;

use screenglow_core::color::{Rgb, Rgb8, rgb_to_hsv};
use screenglow_core::enhance::{enhance_palette, shadow_depth};
use screenglow_core::geometry::Zone;
use screenglow_core::model::Screen;
use screenglow_core::projection::{Sample, bake_physical};
use screenglow_core::sampling::{AccentStats, Sampler};

const W: usize = 128;
const H: usize = 72;
/// (name, color vibrance, shadow depth)
const VARIANTS: [(&str, f64, f64); 6] = [
    ("Natural", 0.0, 0.0),
    ("Vibrance 50%", 0.5, 0.0),
    ("Vibrance 100%", 1.0, 0.0),
    ("Shadow 50%", 0.0, 0.5),
    ("Shadow 100%", 0.0, 1.0),
    ("Both 100%", 1.0, 1.0),
];
const SCENES: [&str; 6] = [
    "White + small red",
    "Gray + blue / green",
    "Black + bright lights",
    "Pastels",
    "Competing hues",
    "Neutral ramp",
];

/// The research scenes, identical to `color_research`.
fn pixel(scene: usize, x: usize, y: usize) -> Rgb8 {
    match scene {
        0 if (55..73).contains(&x) && (25..45).contains(&y) => [242, 22, 24],
        0 => [245; 3],
        1 if (23..61).contains(&x) && (13..44).contains(&y) => [15, 58, 240],
        1 if (68..108).contains(&x) && (31..62).contains(&y) => [20, 220, 48],
        1 => [144; 3],
        2 if (35..47).contains(&x) && (26..46).contains(&y) => [250, 140, 27],
        2 if (77..87).contains(&x) && (36..56).contains(&y) => [47, 168, 255],
        2 => [10; 3],
        3 => [[236, 192, 201], [217, 232, 214], [195, 205, 239]][(x / 43).min(2)],
        4 => [[241, 29, 42], [29, 221, 78], [35, 57, 245]][(x / 9 + y / 12) % 3],
        _ => [u8::try_from(26 + y * 216 / H).expect("in range"); 3],
    }
}

fn taps() -> [Sample; 9] {
    let mut screen = Screen::new("synthetic", 0.0, 0.0, 2.0);
    screen.z = 1.3;
    screen.aspect = 16.0 / 9.0;
    std::array::from_fn(|i| {
        let z = 1.3 + (1.0 - (i / 3) as f64) * 0.34;
        let point = Zone {
            index: i,
            x: (i % 3) as f64 - 1.0,
            y: 1.0,
            z,
            image_y: None,
        };
        bake_physical(&screen, &screen.axes(), &point, z, 1.0, 0.0, 9)
    })
}

fn hex(rgb: Rgb) -> String {
    let byte = screenglow_core::numeric::channel_u8;
    format!("#{:02X}{:02X}{:02X}", byte(rgb[0]), byte(rgb[1]), byte(rgb[2]))
}

/// Tap colors of a frame for one variant, through the production path.
fn evaluate(sampler: &mut Sampler, frame: &[u8], taps: &[Sample; 9], vibrance: f64, shadow: f64) -> [Rgb; 9] {
    let mut accents = AccentStats::default();
    let data = if vibrance > 0.0 {
        sampler.sample_with_accents(frame, W, H, &mut accents)
    } else {
        sampler.sample(frame, W, H)
    };
    let mut palette = data.palette();
    if vibrance > 0.0 {
        enhance_palette(&mut palette, &accents, vibrance);
    }
    std::array::from_fn(|i| shadow_depth(taps[i].read(&palette), shadow))
}

fn main() -> std::io::Result<()> {
    let output = std::env::args_os()
        .nth(1)
        .map_or_else(|| std::path::PathBuf::from("."), std::path::PathBuf::from);
    std::fs::create_dir_all(&output)?;
    let taps = taps();
    let mut sampler = Sampler::new();
    let mut points = String::from("scene,variant,point,rgb,saturation,value\n");
    let mut times: Vec<Vec<f64>> = vec![Vec::new(); VARIANTS.len()];
    for (scene, name) in SCENES.iter().enumerate() {
        let frame: Vec<u8> = (0..H)
            .flat_map(|y| (0..W).flat_map(move |x| pixel(scene, x, y)))
            .collect();
        for (variant, (label, vibrance, shadow)) in VARIANTS.iter().enumerate() {
            let colors = evaluate(&mut sampler, &frame, &taps, *vibrance, *shadow);
            for _ in 0..25 {
                let start = Instant::now();
                black_box(evaluate(
                    &mut sampler,
                    black_box(&frame),
                    &taps,
                    *vibrance,
                    *shadow,
                ));
                times[variant].push(start.elapsed().as_secs_f64() * 1000.0);
            }
            for (point, color) in colors.iter().enumerate() {
                let hsv = rgb_to_hsv(color[0] / 255.0, color[1] / 255.0, color[2] / 255.0);
                writeln!(
                    points,
                    "{name},{label},{point},{},{:.4},{:.4}",
                    hex(*color),
                    hsv.saturation,
                    hsv.value
                )
                .expect("write string");
            }
        }
    }
    let mut timing = String::from("variant,median_ms,p95_ms\n");
    for ((label, _, _), values) in VARIANTS.iter().zip(&mut times) {
        values.sort_by(f64::total_cmp);
        writeln!(
            timing,
            "{label},{:.4},{:.4}",
            values[values.len() / 2],
            values[(values.len() * 95).div_ceil(100) - 1]
        )
        .expect("write string");
    }
    let mut motion = String::from("boundary_px,variant,rgb,max_channel_change\n");
    for (label, vibrance, shadow) in VARIANTS {
        let mut previous: Option<[u8; 3]> = None;
        for offset in 0..=16 {
            let boundary = 56 + offset;
            let frame: Vec<u8> = (0..H)
                .flat_map(|_| {
                    (0..W).flat_map(|x| {
                        if x < boundary {
                            [237, 25, 30]
                        } else {
                            [25, 224, 51]
                        }
                    })
                })
                .collect();
            let color = evaluate(&mut sampler, &frame, &taps, vibrance, shadow)[4];
            let bytes = color.map(screenglow_core::numeric::channel_u8);
            let jump = previous.map_or(0, |before| {
                bytes
                    .iter()
                    .zip(before)
                    .map(|(now, then)| now.abs_diff(then))
                    .max()
                    .unwrap_or_default()
            });
            previous = Some(bytes);
            writeln!(motion, "{boundary},{label},{},{jump}", hex(color)).expect("write string");
        }
    }
    std::fs::write(output.join("points.csv"), points)?;
    std::fs::write(output.join("timing.csv"), timing)?;
    std::fs::write(output.join("motion.csv"), motion)
}
