//! Offline SDR color experiments. No capture, application settings or device access.
use std::fmt::Write as _;
use std::hint::black_box;
use std::time::Instant;

use screenglow_core::color::{Rgb, Rgb8};
use screenglow_core::geometry::Zone;
use screenglow_core::model::Screen;
use screenglow_core::projection::{Sample, bake_physical};
use screenglow_core::sampling::Sampler;

const W: usize = 128;
const H: usize = 72;
const METHODS: [&str; 9] = [
    "ScreenGlow",
    "Mean sRGB",
    "Mean linear",
    "Saturation weight",
    "Chroma weight",
    "Luminance weight",
    "Dominant hue",
    "Shadow curve",
    "Selective accents",
];
const SCENES: [&str; 6] = [
    "White + small red",
    "Gray + blue / green",
    "Black + bright lights",
    "Pastels",
    "Competing hues",
    "Neutral ramp",
];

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

fn extrema(rgb: Rgb) -> (f64, f64) {
    (
        rgb.into_iter().fold(0.0, f64::max),
        rgb.into_iter().fold(255.0, f64::min),
    )
}

fn rgb8(rgb: Rgb) -> Rgb8 {
    rgb.map(screenglow_core::numeric::channel_u8)
}

fn linear(v: u8) -> f64 {
    let v = f64::from(v) / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn encode(v: f64) -> f64 {
    255.0
        * if v <= 0.003_130_8 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
}

#[derive(Clone, Copy, Default)]
struct Mean {
    rgb: Rgb,
    weight: f64,
}

impl Mean {
    fn add(&mut self, rgb: Rgb, weight: f64) {
        for (sum, v) in self.rgb.iter_mut().zip(rgb) {
            *sum += v * weight;
        }
        self.weight += weight;
    }

    fn result(self) -> Rgb {
        if self.weight == 0.0 {
            [0.0; 3]
        } else {
            self.rgb.map(|v| v / self.weight)
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Cell {
    base: Mean,
    accent: Mean,
    chroma: f64,
    value_sum: f64,
    hues: [Mean; 6],
}

impl Cell {
    fn add(&mut self, rgb: Rgb8, method: usize, lut: &[f64; 256]) {
        let c = rgb.map(f64::from);
        let (hi, lo) = extrema(c);
        let chroma = hi - lo;
        let saturation = chroma / hi.max(1.0);
        let weight = match method {
            3 => 1.0 + 7.0 * saturation,
            4 => 1.0 + 7.0 * chroma / 255.0,
            5 => 0.1 + (0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]) / 255.0,
            8 => 0.25 + 0.75 * hi / 255.0 + 1.5 * chroma / 255.0,
            _ => 1.0,
        };
        self.base.add(
            if method == 2 {
                rgb.map(|v| lut[usize::from(v)])
            } else {
                c
            },
            weight,
        );
        if method == 6 && chroma >= 48.0 {
            let hsv = screenglow_core::color::rgb_to_hsv(c[0] / 255.0, c[1] / 255.0, c[2] / 255.0);
            let bin = screenglow_core::numeric::index_from_f64(hsv.hue * 6.0).min(5);
            self.hues[bin].add(c, 1.0);
        }
        if method == 8 {
            self.value_sum += hi;
            let strength = ((chroma - 40.0) / 120.0).clamp(0.0, 1.0) * ((hi - 32.0) / 100.0).clamp(0.0, 1.0);
            self.accent.add(c, strength);
            self.chroma += chroma * strength;
        }
    }

    fn finish(self, method: usize, count: usize) -> Rgb {
        let base = self.base.result();
        match method {
            2 => base.map(encode),
            6 => self
                .hues
                .iter()
                .copied()
                .max_by(|a, b| a.weight.total_cmp(&b.weight))
                .filter(|m| m.weight >= 0.015 * count as f64)
                .map_or(base, Mean::result),
            8 if self.accent.weight > 0.0 => {
                let accent = self.accent.result();
                let (hi, lo) = extrema(accent);
                let coverage = self.accent.weight / count as f64;
                let coherence = ((hi - lo) * self.accent.weight / self.chroma).clamp(0.0, 1.0);
                let influence = 0.72 * ((coverage - 0.018) / 0.16).clamp(0.0, 1.0) * coherence.powi(2);
                let mean_value = self.value_sum / count as f64;
                let dark_mix = ((mean_value - 18.0) / 55.0).clamp(0.0, 1.0);
                let mixed: Rgb = std::array::from_fn(|i| base[i] + influence * (accent[i] - base[i]));
                let (peak, _) = extrema(mixed);
                let ceiling = mean_value + (peak - mean_value).max(0.0) * dark_mix;
                mixed.map(|v| v * (ceiling / peak.max(1.0)).min(1.0))
            }
            _ => base,
        }
    }
}

fn palette(frame: &[u8], method: usize, lut: &[f64; 256]) -> [Rgb; 40] {
    let mut cells = [[Cell::default(); 3]; 10];
    let mut counts = [[0; 3]; 10];
    for y in (0..H).step_by(2) {
        for x in (0..W).step_by(2) {
            let section = (x * 3 / W).min(2);
            let at = (y * W + x) * 3;
            let c = [frame[at], frame[at + 1], frame[at + 2]];
            for row in [0, 1 + y / 8] {
                cells[row][section].add(c, method, lut);
                counts[row][section] += 1;
            }
        }
    }
    let mut colors = [[0.0; 3]; 40];
    for row in 0..10 {
        let regions: [Rgb; 3] =
            std::array::from_fn(|section| cells[row][section].finish(method, counts[row][section]));
        colors[row * 4..row * 4 + 3].copy_from_slice(&regions);
        colors[row * 4 + 3] = std::array::from_fn(|c| (regions[0][c] + regions[1][c] + regions[2][c]) / 3.0);
    }
    colors
}

fn tone(rgb: Rgb, method: usize) -> Rgb {
    if !matches!(method, 7 | 8) {
        return rgb;
    }
    let (hi, _) = extrema(rgb);
    if hi <= 12.0 {
        return [0.0; 3];
    }
    let v = ((hi - 12.0) / 243.0).clamp(0.0, 1.0);
    let gain = 255.0 * v.powf(1.45) / hi;
    rgb.map(|value| value * gain)
}

fn points() -> [Sample; 9] {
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

fn hex(rgb: Rgb8) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

fn rect(svg: &mut String, x: usize, y: usize, width: usize, height: usize, color: Rgb8) {
    writeln!(
        svg,
        "<rect x='{x}' y='{y}' width='{width}' height='{height}' fill='{}'/>",
        hex(color)
    )
    .expect("write string");
}

fn motion(lut: &[f64; 256], plan: &Sample) -> String {
    let mut csv = String::from("boundary_px,method,rgb,max_channel_change\n");
    let mut previous = [[0_u8; 3]; 3];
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
        for (index, method) in [1, 6, 8].into_iter().enumerate() {
            let color = rgb8(tone(plan.read(&palette(&frame, method, lut)), method));
            let jump = if offset == 0 {
                0
            } else {
                color
                    .into_iter()
                    .zip(previous[index])
                    .map(|(now, before)| now.abs_diff(before))
                    .max()
                    .unwrap_or_default()
            };
            previous[index] = color;
            writeln!(csv, "{boundary},{},{},{jump}", METHODS[method], hex(color)).expect("write string");
        }
    }
    csv
}

fn main() -> std::io::Result<()> {
    let output = std::env::args_os()
        .nth(1)
        .map_or_else(|| std::path::PathBuf::from("."), std::path::PathBuf::from);
    std::fs::create_dir_all(&output)?;
    let lut = std::array::from_fn(|i| linear(u8::try_from(i).expect("LUT index")));
    let plans = points();
    let mut sampler = Sampler::new();
    let mut svg = String::from(
        "<svg xmlns='http://www.w3.org/2000/svg' width='1235' height='632' viewBox='0 0 1235 632'><rect width='100%' height='100%' fill='#151920'/><g fill='#F1F4F7' font-family='sans-serif' font-size='12'>\n",
    );
    let mut csv = String::from("scene,method,point,row,column,rgb,saturation,value\n");
    let mut times: [Vec<f64>; 9] = std::array::from_fn(|_| Vec::with_capacity(150));
    for (index, name) in METHODS.iter().enumerate() {
        writeln!(svg, "<text x='{}' y='22'>{name}</text>", 210 + index * 112).expect("write string");
    }
    for (scene, name) in SCENES.iter().enumerate() {
        let frame: Vec<u8> = (0..H)
            .flat_map(|y| (0..W).flat_map(move |x| pixel(scene, x, y)))
            .collect();
        let top = 43 + scene * 96;
        writeln!(svg, "<text x='14' y='{top}'>{name}</text>").expect("write string");
        for y in 0..H {
            let mut x = 0;
            while x < W {
                let c = pixel(scene, x, y);
                let width = (x..W).take_while(|&at| pixel(scene, at, y) == c).count();
                rect(&mut svg, 14 + x, top + 7 + y, width, 1, c);
                x += width;
            }
        }
        for (method, label) in METHODS.iter().enumerate() {
            let evaluate = |sampler: &mut Sampler| -> [Rgb8; 9] {
                let production = matches!(method, 0 | 7);
                let colors = production.then(|| sampler.sample(black_box(&frame), W, H).palette());
                let alternative = (!production).then(|| palette(black_box(&frame), method, &lut));
                let source = colors
                    .as_deref()
                    .or_else(|| alternative.as_ref().map(<[_; 40]>::as_slice))
                    .expect("one palette");
                std::array::from_fn(|i| rgb8(tone(plans[i].read(source), method)))
            };
            let colors = evaluate(&mut sampler);
            for _ in 0..25 {
                let start = Instant::now();
                black_box(evaluate(&mut sampler));
                times[method].push(start.elapsed().as_secs_f64() * 1000.0);
            }
            for (i, c) in colors.into_iter().enumerate() {
                rect(
                    &mut svg,
                    210 + method * 112 + (i % 3) * 28,
                    top + 7 + (i / 3) * 24,
                    26,
                    22,
                    c,
                );
                let hsv = screenglow_core::color::rgb_to_hsv(
                    f64::from(c[0]) / 255.0,
                    f64::from(c[1]) / 255.0,
                    f64::from(c[2]) / 255.0,
                );
                writeln!(
                    csv,
                    "{name},{label},{i},{},{},{},{:.4},{:.4}",
                    i / 3,
                    i % 3,
                    hex(c),
                    hsv.saturation,
                    hsv.value
                )
                .expect("write string");
            }
        }
    }
    svg.push_str("<text x='14' y='625'>Source RGB888 at left. Each 3×3 tile shows the nine fixed Physical Projection sample points in output order.</text></g></svg>");
    let mut timing = String::from("method,median_ms,p95_ms\n");
    for (name, times) in METHODS.iter().zip(&mut times) {
        times.sort_by(f64::total_cmp);
        writeln!(
            timing,
            "{name},{:.4},{:.4}",
            times[times.len() / 2],
            times[(times.len() * 95).div_ceil(100) - 1]
        )
        .expect("write string");
    }
    std::fs::write(output.join("comparison.svg"), svg)?;
    std::fs::write(output.join("points.csv"), csv)?;
    std::fs::write(output.join("timing.csv"), timing)?;
    std::fs::write(output.join("motion.csv"), motion(&lut, &plans[4]))
}
