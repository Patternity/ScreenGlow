//! Spatial sampling audit: measurements, heatmaps and response curves from production code.
//!
//! `cargo run --release -p screenglow-core --example sampling_audit -- OUT_DIR [CONFIG]`
//!
//! Synthetic frames at the production capture size go through the production sampler, bake
//! and render; [`SamplingMap`] expands the baked taps over the sampler's own pixel grouping.
//! With CONFIG (a copy of a configuration file, read only) the active display and every
//! physical light of that room are measured too. No desktop image is ever read.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;
use std::time::Instant;

use screenglow_core::color::{BLACK, Rgb};
use screenglow_core::engine::backend::{CAPTURE_HEIGHT, CAPTURE_WIDTH};
use screenglow_core::frames::FrameSet;
use screenglow_core::model::{
    DeviceId, Light, LightId, LightIndex, LightingMode, ProjectionModel, Screen, Settings, Shape, Transport,
};
use screenglow_core::sampling::{LightingData, SampleLayout, Sampler};
use screenglow_core::sampling_map::SamplingMap;
use screenglow_core::spatial::{BakeOptions, PaletteInput, RenderInput, SpatialPlan, light_mapping};

const W: usize = CAPTURE_WIDTH;
const H: usize = CAPTURE_HEIGHT;
const RED: [u8; 3] = [200, 40, 40];
const BLUE: [u8; 3] = [40, 40, 200];
const GREEN: [u8; 3] = [40, 200, 40];

type Error = Box<dyn std::error::Error>;

fn display(aspect: f64) -> Screen {
    let mut screen = Screen::new("REF", 0.0, 0.0, 1.6);
    screen.aspect = aspect;
    screen.z = 1.2;
    screen
}

fn neutral(screen: &Screen, lights: Vec<Light>, mode: LightingMode, projection: ProjectionModel) -> Settings {
    let mut settings = Settings {
        projection,
        lighting_mode: mode,
        smoothing: 0.0,
        saturation: 1.0,
        brightness: 1.0,
        color_vibrance: 0.0,
        shadow_depth: 0.0,
        attenuation: 0.0,
        audio_effects: false,
        spatial_audio: false,
        decorative: false,
        lamp_confirmations: false,
        ..Settings::default()
    };
    settings.room.width = 10.0;
    settings.room.height = 10.0;
    settings.room.screens.push(screen.clone());
    settings.room.lights = lights;
    screen.key().clone_into(&mut settings.active);
    settings
}

fn point(screen: &Screen, s: f64, depth: f64, z: f64) -> Light {
    let half = screen.width / 2.0;
    let mut light = Light::new("point", "point", screen.x + s * half, screen.y + depth * half);
    light.device = Some(DeviceId::new(Transport::Simulated, "point"));
    light.shape = Shape::SinglePoint;
    light.zone_count = 1;
    light.z = z;
    light
}

/// A synthetic level that must fit a channel.
fn byte(level: usize) -> u8 {
    u8::try_from(level).expect("synthetic level fits a byte")
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to 0..=255 first"
)]
fn channel(value: f64) -> u8 {
    value.clamp(0.0, 255.0).round() as u8
}

fn frame(color: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
    let mut frame = vec![0_u8; W * H * 3];
    for y in 0..H {
        for x in 0..W {
            frame[(y * W + x) * 3..(y * W + x) * 3 + 3].copy_from_slice(&color(x, y));
        }
    }
    frame
}

fn analyze(frame: &[u8]) -> (LightingData, SampleLayout) {
    let mut sampler = Sampler::new();
    let data = sampler.sample(frame, W, H);
    (data, sampler.layout())
}

fn maps(settings: &Settings, screen: &Screen, light: &Light, count: usize, frame: &[u8]) -> Vec<SamplingMap> {
    let (_, layout) = analyze(frame);
    light_mapping(screen, settings, light, count, layout.bands)
        .iter()
        .map(|mapping| SamplingMap::from_taps(&mapping.taps, &layout, Some(frame)))
        .collect()
}

fn render(settings: &Settings, screen: &Screen, count: usize, frame: &[u8]) -> Vec<Rgb> {
    let (data, layout) = analyze(frame);
    let counts: HashMap<LightId, usize> = settings
        .room
        .lights
        .iter()
        .filter(|light| light.is_physical())
        .map(|light| (light.id.clone(), count))
        .collect();
    let options = BakeOptions {
        bands: layout.bands,
        preview: false,
        screen_enabled: true,
        local_enabled: true,
    };
    let mut plan = SpatialPlan::new(Some(screen), settings, &counts, options);
    let lights = LightIndex::new(&settings.room);
    let (gains, pulses) = (HashMap::new(), HashMap::new());
    let input = RenderInput {
        palette: Some(PaletteInput::natural(1, &data)),
        static_color: BLACK,
        settings,
        lights: &lights,
        emitter_gain: &gains,
        now: 0.0,
        pulses: &pulses,
        events_only: false,
        native: None,
    };
    let mut out = FrameSet::new();
    plan.render(&input, &mut out);
    let id = settings.room.lights[0].id.as_str();
    out.iter()
        .find(|frame| frame.id.as_str() == id)
        .map(|frame| frame.colors.clone())
        .unwrap_or_default()
}

fn neutral_frame() -> Vec<u8> {
    frame(|_, _| [200, 100, 100])
}

// ----- PNG (stored deflate, no dependency) -------------------------------------------------

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn png(path: &Path, width: usize, height: usize, rgb: &[u8]) -> Result<(), Error> {
    let mut raw = Vec::with_capacity((width * 3 + 1) * height);
    for row in rgb.chunks_exact(width * 3) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut zlib = vec![0x78, 0x01];
    for (index, block) in raw.chunks(65_535).enumerate() {
        let last = index == raw.len().div_ceil(65_535) - 1;
        zlib.push(u8::from(last));
        let length = u16::try_from(block.len())?;
        zlib.extend_from_slice(&length.to_le_bytes());
        zlib.extend_from_slice(&(!length).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    let (mut a, mut b) = (1_u32, 0_u32);
    for byte in &raw {
        a = (a + u32::from(*byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        file.extend_from_slice(&u32::try_from(data.len()).unwrap_or(0).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        file.extend_from_slice(&body);
        file.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut header = Vec::new();
    header.extend_from_slice(&u32::try_from(width)?.to_be_bytes());
    header.extend_from_slice(&u32::try_from(height)?.to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(b"IHDR", &header);
    chunk(b"IDAT", &zlib);
    chunk(b"IEND", &[]);
    std::fs::write(path, file)?;
    Ok(())
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let value = chunk.iter().enumerate().fold(0_u32, |value, (index, byte)| {
            value | u32::from(*byte) << (16 - 8 * index)
        });
        for index in 0..4 {
            if index <= chunk.len() {
                text.push(char::from(ALPHABET[((value >> (18 - 6 * index)) & 63) as usize]));
            } else {
                text.push('=');
            }
        }
    }
    text
}

/// A heatmap of a sampling map as SVG: the capture-resolution weights as an embedded PNG,
/// with the display center crosshair (gray), the weighted bounds (dashed), the weighted
/// centroid (green) and the peak sample (cyan) drawn as vectors.
fn heatmap(path: &Path, map: &SamplingMap, title: &str) -> Result<(), Error> {
    let peak = map.weights.iter().copied().fold(0.0_f64, f64::max).max(1e-12);
    let mut rgb = vec![0_u8; W * H * 3];
    for y in 0..H {
        for x in 0..W {
            let weight = map.weight(x, y);
            let pixel = if weight == 0.0 {
                if x.is_multiple_of(2) && y.is_multiple_of(2) {
                    [28, 32, 40]
                } else {
                    [12, 14, 18]
                }
            } else {
                let t = (weight / peak).sqrt();
                [
                    channel(255.0 * t),
                    channel(180.0 * t * t),
                    channel(40.0 + 60.0 * (1.0 - t)),
                ]
            };
            rgb[(y * W + x) * 3..(y * W + x) * 3 + 3].copy_from_slice(&pixel);
        }
    }
    let png_path = path.with_extension("png");
    png(&png_path, W, H, &rgb)?;
    let encoded = base64(&std::fs::read(&png_path)?);
    std::fs::remove_file(&png_path)?;
    let (width, height) = (W as f64 * 6.0, H as f64 * 6.0);
    let s = map.stats;
    let (cx, cy) = (s.centroid_u * width, s.centroid_v * height);
    let (px, py) = (s.peak[0] * width, s.peak[1] * height);
    let svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='{width}' height='{total}' font-family='sans-serif' font-size='12'>\n\
         <rect width='100%' height='100%' fill='#0b0e13'/>\n\
         <image width='{width}' height='{height}' style='image-rendering:pixelated' href='data:image/png;base64,{encoded}'/>\n\
         <line x1='{half_w}' y1='0' x2='{half_w}' y2='{height}' stroke='#9aa4b1' stroke-width='1'/>\n\
         <line x1='0' y1='{half_h}' x2='{width}' y2='{half_h}' stroke='#9aa4b1' stroke-width='1'/>\n\
         <rect x='{bx:.1}' y='{by:.1}' width='{bw:.1}' height='{bh:.1}' fill='none' stroke='#d6dee8' stroke-dasharray='5 4'/>\n\
         <circle cx='{px:.1}' cy='{py:.1}' r='6' fill='none' stroke='#00dcff' stroke-width='2'/>\n\
         <line x1='{cx:.1}' y1='{y0:.1}' x2='{cx:.1}' y2='{y1:.1}' stroke='#3cff5a' stroke-width='2'/>\n\
         <line x1='{x0:.1}' y1='{cy:.1}' x2='{x1:.1}' y2='{cy:.1}' stroke='#3cff5a' stroke-width='2'/>\n\
         <text x='8' y='{t1}' fill='#d6dee8'>{title}</text>\n\
         <text x='8' y='{t2}' fill='#94a1b0'>centroid u {cu:.4} ({du:+.2} % of width), v {cv:.4}; left {left:.1} % / right {right:.1} %; \
         gray: display center, green: centroid, cyan: peak, dashed: weighted bounds</text>\n</svg>\n",
        total = height + 44.0,
        half_w = width / 2.0,
        half_h = height / 2.0,
        bx = s.bounds[0] * width,
        by = s.bounds[1] * height,
        bw = (s.bounds[2] - s.bounds[0]) * width,
        bh = (s.bounds[3] - s.bounds[1]) * height,
        y0 = cy - 14.0,
        y1 = cy + 14.0,
        x0 = cx - 14.0,
        x1 = cx + 14.0,
        t1 = height + 18.0,
        t2 = height + 36.0,
        cu = s.centroid_u,
        du = (s.centroid_u - 0.5) * 100.0,
        cv = s.centroid_v,
        left = s.left / s.total * 100.0,
        right = s.right / s.total * 100.0,
    );
    std::fs::write(path, svg)?;
    Ok(())
}

/// An SVG line chart of horizontal response curves.
fn chart(path: &Path, title: &str, series: &[(&str, &str, Vec<f64>)]) -> Result<(), Error> {
    let (width, height, margin) = (900.0, 360.0, 40.0);
    let peak = series
        .iter()
        .flat_map(|(_, _, values)| values.iter().copied())
        .fold(0.0_f64, f64::max)
        .max(1e-12);
    let mut svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='{width}' height='{height}' font-family='sans-serif' font-size='12'>\n\
         <rect width='100%' height='100%' fill='#0b0e13'/>\n<text x='{margin}' y='22' fill='#d6dee8'>{title}</text>\n\
         <line x1='{x}' y1='{margin}' x2='{x}' y2='{}' stroke='#555' stroke-dasharray='4 4'/>\n",
        height - margin,
        x = margin + (width - 2.0 * margin) / 2.0
    );
    for (index, (label, color, values)) in series.iter().enumerate() {
        let mut points = String::new();
        for (column, value) in values.iter().enumerate() {
            let x = margin + (column as f64 + 0.5) / values.len() as f64 * (width - 2.0 * margin);
            let y = height - margin - value / peak * (height - 2.0 * margin - 20.0);
            let _ = write!(points, "{x:.1},{y:.1} ");
        }
        let _ = writeln!(
            svg,
            "<polyline fill='none' stroke='{color}' stroke-width='1.5' points='{points}'/>\n<text x='{}' y='{}' fill='{color}'>{label}</text>",
            width - 260.0,
            40.0 + 16.0 * index as f64
        );
    }
    let _ = writeln!(
        svg,
        "<text x='{margin}' y='{}' fill='#94a1b0'>capture column 0 (left) … 127 (right); dashed: display center</text>\n</svg>",
        height - 12.0
    );
    std::fs::write(path, svg)?;
    Ok(())
}

// ----- measurements -------------------------------------------------------------------------

fn stats_row(label: &str, map: &SamplingMap) -> String {
    let s = map.stats;
    let delta = s.centroid_u - 0.5;
    format!(
        "{label},{:.6},{:.6},{:+.6},{:+.4},{:+.3},{:+.2},{:+.2},{:.5},{:.5},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{}",
        s.centroid_u,
        s.centroid_v,
        delta,
        delta * 100.0,
        delta * W as f64,
        delta * 3440.0,
        delta * 5504.0,
        s.variance_u.sqrt(),
        s.variance_v.sqrt(),
        s.bounds[0],
        s.bounds[2],
        s.left / s.total,
        s.right / s.total,
        s.middle / s.total,
        s.peak[0],
        s.peak[1],
        s.total,
        s.bounds[1],
        s.samples
    )
}

const STATS_COLUMNS: &str = "centroid_u,centroid_v,delta_u,delta_percent_width,delta_capture_px,delta_px_3440,delta_px_5504,sigma_u,sigma_v,min_u,max_u,left_share,right_share,middle_share,peak_u,peak_v,total_weight,min_v,samples";

fn baseline(directory: &Path) -> Result<String, Error> {
    let frame = neutral_frame();
    let mut csv = format!("case,{STATS_COLUMNS}\n");
    let mut summary = String::new();
    for (mode_label, mode, projection, field) in [
        ("direct", LightingMode::Direct, ProjectionModel::Physical, 64),
        (
            "virtual-physical",
            LightingMode::Virtual,
            ProjectionModel::Physical,
            64,
        ),
        (
            "virtual-field16",
            LightingMode::Virtual,
            ProjectionModel::Directional,
            16,
        ),
        (
            "virtual-field64",
            LightingMode::Virtual,
            ProjectionModel::Directional,
            64,
        ),
        (
            "virtual-field128",
            LightingMode::Virtual,
            ProjectionModel::Directional,
            128,
        ),
    ] {
        for depth in [0.25, 1.0, 3.0] {
            for s in [-1.4, -0.7, -0.15, 0.0, 0.15, 0.7, 1.4] {
                let screen = display(16.0 / 9.0);
                let light = point(&screen, s, depth, 1.2);
                let mut settings = neutral(&screen, vec![light.clone()], mode, projection);
                settings.sphere_width = field;
                let map = maps(&settings, &screen, &light, 1, &frame).remove(0);
                let label = format!("{mode_label} depth={depth} s={s:+}");
                let _ = writeln!(csv, "{}", stats_row(&label, &map));
                if depth == 1.0 && [-0.7, 0.0, 0.7].contains(&s) {
                    let _ = writeln!(summary, "{}", stats_row(&label, &map));
                    if mode_label == "direct" {
                        heatmap(
                            &directory.join(format!("heatmap-direct-s{s:+}.svg")),
                            &map,
                            &format!("Direct / Virtual (Physical), point at s = {s:+}, depth 1"),
                        )?;
                    }
                    if mode_label == "virtual-field64" {
                        heatmap(
                            &directory.join(format!("heatmap-field64-s{s:+}.svg")),
                            &map,
                            &format!("Virtual directional field 64, point at s = {s:+}, depth 1"),
                        )?;
                    }
                }
            }
        }
    }
    std::fs::write(directory.join("centroids.csv"), csv)?;
    Ok(summary)
}

fn mirror(directory: &Path) -> Result<(), Error> {
    let frame = neutral_frame();
    let mut csv = String::from(
        "depth,z,s,left_u,right_u,sum_minus_one,left_total,right_total,left_sigma,right_sigma\n",
    );
    for depth in [0.25, 1.0, 3.0] {
        for z in [0.8, 1.2, 1.6] {
            for s in [0.15, 0.5, 1.0, 1.4] {
                let screen = display(16.0 / 9.0);
                let measure = |s: f64| {
                    let light = point(&screen, s, depth, z);
                    let settings = neutral(
                        &screen,
                        vec![light.clone()],
                        LightingMode::Direct,
                        ProjectionModel::Physical,
                    );
                    maps(&settings, &screen, &light, 1, &frame).remove(0).stats
                };
                let (left, right) = (measure(-s), measure(s));
                let _ = writeln!(
                    csv,
                    "{depth},{z},{s},{:.6},{:.6},{:+.6},{:.6},{:.6},{:.5},{:.5}",
                    left.centroid_u,
                    right.centroid_u,
                    left.centroid_u + right.centroid_u - 1.0,
                    left.total,
                    right.total,
                    left.variance_u.sqrt(),
                    right.variance_u.sqrt()
                );
            }
        }
    }
    std::fs::write(directory.join("mirror.csv"), csv)?;
    Ok(())
}

fn colors(directory: &Path) -> Result<(), Error> {
    let screen = display(16.0 / 9.0);
    let split = frame(|x, _| if x < W / 2 { RED } else { BLUE });
    let swapped = frame(|x, _| if x < W / 2 { BLUE } else { RED });
    let thirds = frame(|x, _| match x * 3 / W {
        0 => RED,
        1 => GREEN,
        _ => BLUE,
    });
    let ramp = frame(|x, _| [200, byte(40 + x), 40]);
    let luminance = frame(|x, _| [byte(40 + x); 3]);
    let black_ramp = frame(|x, _| [byte(x * 255 / (W - 1)); 3]);
    for (name, image) in [
        ("frame-red-blue.png", &split),
        ("frame-blue-red.png", &swapped),
        ("frame-thirds.png", &thirds),
        ("frame-equal-weight-ramp.png", &ramp),
        ("frame-luminance-ramp.png", &luminance),
        ("frame-black-to-white.png", &black_ramp),
    ] {
        png(&directory.join(name), W, H, image)?;
    }
    let mut csv = String::from(
        "s,red_share_split,red_share_swapped,thirds_red,thirds_green,thirds_blue,equal_weight_ramp_green,luminance_ramp,black_to_white_ramp\n",
    );
    let share = |color: Rgb| (color[0] - 40.0) / ((color[0] - 40.0) + (color[2] - 40.0));
    for s in [-1.4, -0.7, -0.15, 0.0, 0.15, 0.7, 1.4] {
        let light = point(&screen, s, 1.0, 1.2);
        let settings = neutral(
            &screen,
            vec![light],
            LightingMode::Direct,
            ProjectionModel::Physical,
        );
        let t = render(&settings, &screen, 1, &thirds)[0];
        let sum = (t[0] - 40.0) + (t[1] - 40.0) + (t[2] - 40.0);
        let _ = writeln!(
            csv,
            "{s:+},{:.5},{:.5},{:.4},{:.4},{:.4},{:.3},{:.3},{:.3}",
            share(render(&settings, &screen, 1, &split)[0]),
            share(render(&settings, &screen, 1, &swapped)[0]),
            (t[0] - 40.0) / sum,
            (t[1] - 40.0) / sum,
            (t[2] - 40.0) / sum,
            render(&settings, &screen, 1, &ramp)[0][1],
            render(&settings, &screen, 1, &luminance)[0][0],
            render(&settings, &screen, 1, &black_ramp)[0][0],
        );
    }
    std::fs::write(directory.join("colors.csv"), csv)?;
    Ok(())
}

fn stripe(directory: &Path) -> Result<(), Error> {
    let screen = display(16.0 / 9.0);
    let background = frame(|_, _| RED);
    let mut csv = String::from("column");
    let mut series = Vec::new();
    let mut columns: Vec<Vec<f64>> = Vec::new();
    for (s, color) in [(-0.8, "#ff6b6b"), (0.0, "#2ee6d6"), (0.8, "#6b8bff")] {
        let light = point(&screen, s, 1.0, 1.2);
        let settings = neutral(
            &screen,
            vec![light.clone()],
            LightingMode::Direct,
            ProjectionModel::Physical,
        );
        let map = maps(&settings, &screen, &light, 1, &background).remove(0);
        let base = render(&settings, &screen, 1, &background)[0][2];
        let response: Vec<f64> = (0..W)
            .map(|stripe| {
                let image = frame(|x, _| if x == stripe { BLUE } else { RED });
                (render(&settings, &screen, 1, &image)[0][2] - base) / f64::from(BLUE[2] - RED[2])
            })
            .collect();
        let _ = write!(csv, ",runtime_s{s:+},baked_s{s:+}");
        columns.push(response.clone());
        columns.push(map.column_profile());
        // Pairs of capture columns (only even columns are sampled) for a readable curve.
        let paired: Vec<f64> = response.chunks(2).map(|pair| pair.iter().sum()).collect();
        series.push((
            match s {
                -0.8 => "left point (s = −0.8)",
                0.0 => "center point (s = 0)",
                _ => "right point (s = +0.8)",
            },
            color,
            paired,
        ));
    }
    csv.push('\n');
    for column in 0..W {
        let _ = write!(csv, "{column}");
        for values in &columns {
            let _ = write!(csv, ",{:.6}", values[column]);
        }
        csv.push('\n');
    }
    std::fs::write(directory.join("stripe-response.csv"), csv)?;
    chart(
        &directory.join("stripe-response.svg"),
        "Moving one-column stripe: runtime response per sampled column pair (Direct, depth 1 half width)",
        &series,
    )
}

/// Content-dependent border trimming: dark (max channel ≤ 18) columns at either end are
/// removed as letterbox bars, at most a quarter per side, which moves every third.
fn trimming(directory: &Path) -> Result<String, Error> {
    let screen = display(3440.0 / 1440.0);
    let light = point(&screen, 0.0, 1.0, screen.z);
    let settings = neutral(
        &screen,
        vec![light.clone()],
        LightingMode::Direct,
        ProjectionModel::Physical,
    );
    let mut csv = format!(
        "scenario,left_dark_percent,right_dark_percent,trim_left_columns,trim_right_columns,{STATS_COLUMNS}\n"
    );
    let mut summary = String::new();
    // Dark UI at #0F0F0F (15) is below the sampler's dark threshold; content at 128.
    for (scenario, left, right) in [
        ("no dark area", 0.0, 0.0),
        ("narrow dark strip at the left (dock-like)", 2.0, 0.0),
        ("dark panel, 5 % left", 5.0, 0.0),
        ("dark panel, 10 % left", 10.0, 0.0),
        ("dark panel, 25 % left", 25.0, 0.0),
        ("dark window, 40 % left", 40.0, 0.0),
        ("16:9 video pillarboxed on 21:9", 12.8, 12.8),
    ] {
        let image = frame(|x, _| {
            let u = (x as f64 + 0.5) / W as f64 * 100.0;
            if u < left || u > 100.0 - right {
                [15, 15, 15]
            } else {
                [128, 128, 128]
            }
        });
        let (_, layout) = analyze(&image);
        let map = maps(&settings, &screen, &light, 1, &image).remove(0);
        let row = stats_row(scenario, &map);
        let (_, rest) = row.split_once(',').unwrap_or_default();
        let _ = writeln!(
            csv,
            "{scenario},{left},{right},{},{},{rest}",
            layout.left * 2,
            W - layout.right * 2
        );
        let _ = writeln!(
            summary,
            "{scenario}: trimmed {} left / {} right capture columns, centered point u = {:.4} ({:+.2} % of width), left/right {:.1} % / {:.1} %",
            layout.left * 2,
            W - layout.right * 2,
            map.stats.centroid_u,
            (map.stats.centroid_u - 0.5) * 100.0,
            map.stats.left / map.stats.total * 100.0,
            map.stats.right / map.stats.total * 100.0
        );
    }
    std::fs::write(directory.join("trimming.csv"), csv)?;
    Ok(summary)
}

fn aspects(directory: &Path) -> Result<(), Error> {
    let frame = neutral_frame();
    let mut csv = format!("case,{STATS_COLUMNS}\n");
    for (width, height) in [
        (1920.0, 1080.0),
        (2560.0, 1440.0),
        (3440.0, 1440.0),
        (3840.0, 2160.0),
        (5504.0, 2304.0),
        (1080.0, 1920.0),
        (1919.0, 1079.0),
    ] {
        for s in [-0.7, 0.0, 0.7] {
            let screen = display(width / height);
            let light = point(&screen, s, 1.0, screen.z);
            let settings = neutral(
                &screen,
                vec![light.clone()],
                LightingMode::Direct,
                ProjectionModel::Physical,
            );
            let map = maps(&settings, &screen, &light, 1, &frame).remove(0);
            let _ = writeln!(csv, "{}", stats_row(&format!("{width}x{height} s={s:+}"), &map));
        }
    }
    std::fs::write(directory.join("aspects.csv"), csv)?;
    Ok(())
}

/// The lights of a configuration copy on its active display (geometry and projection only).
fn configured(directory: &Path, config: &Path) -> Result<String, Error> {
    let mut settings = screenglow_core::config::read(config)?;
    // Measure geometry only: neutral color stages, as for the synthetic scenes.
    settings.smoothing = 0.0;
    settings.saturation = 1.0;
    settings.color_vibrance = 0.0;
    settings.shadow_depth = 0.0;
    let frame = neutral_frame();
    let mut csv = format!("display,light,point,{STATS_COLUMNS}\n");
    let mut summary = format!(
        "active {}; mode {:?}, lighting {:?}, projection {:?}, spread {}\n",
        settings.active, settings.mode, settings.lighting_mode, settings.projection, settings.spread
    );
    // Every display of the room: Follow Cursor and Smart Focus switch the active one.
    for screen in &settings.room.screens {
        for light in settings.room.lights.iter().filter(|light| light.is_physical()) {
            let count = usize::try_from(light.zone_count).unwrap_or(1).max(1);
            let point_maps = maps(&settings, screen, light, count, &frame);
            for (index, map) in point_maps.iter().enumerate() {
                let row = stats_row("", map);
                let _ = writeln!(csv, "{},{},{index}{row}", screen.key(), light.id);
            }
            let combined = SamplingMap::sum(&point_maps).ok_or("no points")?;
            heatmap(
                &directory.join(format!("heatmap-configured-{}-{}.svg", screen.key(), light.id)),
                &combined,
                &format!("{} on {} (sum of {count} points)", light.id, screen.key()),
            )?;
            let _ = writeln!(
                summary,
                "{}",
                stats_row(
                    &format!("{} on {} (all {count} points)", light.id, screen.key()),
                    &combined
                )
            );
        }
        let _ = writeln!(
            summary,
            "  display {} center ({:.3}, {:.3}) width {} aspect {:.4} rotation {}",
            screen.key(),
            screen.x,
            screen.y,
            screen.width,
            screen.aspect,
            screen.rotation
        );
    }
    std::fs::write(directory.join("configured.csv"), csv)?;
    Ok(summary)
}

fn performance(directory: &Path) -> Result<String, Error> {
    let screen = display(3440.0 / 1440.0);
    let mut bar = point(&screen, 0.0, 1.0, 1.2);
    bar.shape = Shape::VerticalLightBar;
    bar.zone_count = 18;
    bar.pixel_height = 1.0;
    let settings = neutral(
        &screen,
        vec![bar.clone()],
        LightingMode::Virtual,
        ProjectionModel::Physical,
    );
    let frame = neutral_frame();
    let iterations = 2000;
    let mut sampler = Sampler::new();
    let started = Instant::now();
    for _ in 0..iterations {
        std::hint::black_box(sampler.sample(std::hint::black_box(&frame), W, H));
    }
    let sample_ms = started.elapsed().as_secs_f64() * 1000.0 / f64::from(iterations);
    let layout = sampler.layout();
    let counts: HashMap<LightId, usize> = [(bar.id.clone(), 18)].into();
    let options = BakeOptions {
        bands: layout.bands,
        preview: false,
        screen_enabled: true,
        local_enabled: true,
    };
    let started = Instant::now();
    for _ in 0..200 {
        std::hint::black_box(SpatialPlan::new(Some(&screen), &settings, &counts, options));
    }
    let bake_ms = started.elapsed().as_secs_f64() * 1000.0 / 200.0;
    let mut field = settings.clone();
    field.projection = ProjectionModel::Directional;
    field.sphere_width = 64;
    let started = Instant::now();
    for _ in 0..50 {
        std::hint::black_box(SpatialPlan::new(Some(&screen), &field, &counts, options));
    }
    let field_ms = started.elapsed().as_secs_f64() * 1000.0 / 50.0;
    let mappings = light_mapping(&screen, &settings, &bar, 18, layout.bands);
    let started = Instant::now();
    for _ in 0..200 {
        for mapping in &mappings {
            std::hint::black_box(SamplingMap::from_taps(&mapping.taps, &layout, Some(&frame)));
        }
    }
    let map_ms = started.elapsed().as_secs_f64() * 1000.0 / 200.0;
    let started = Instant::now();
    for _ in 0..200 {
        std::hint::black_box(SamplingMap::from_taps(&mappings[9].taps, &layout, Some(&frame)));
    }
    let point_ms = started.elapsed().as_secs_f64() * 1000.0 / 200.0;
    let text = format!(
        "sampler_analyze_ms,{sample_ms:.4}\nbake_18_point_bar_physical_ms,{bake_ms:.4}\nbake_18_point_bar_field64_ms,{field_ms:.4}\nsampling_map_one_point_ms,{point_ms:.4}\nsampling_map_18_points_ms,{map_ms:.4}\n"
    );
    std::fs::write(directory.join("performance.csv"), &text)?;
    Ok(text)
}

fn main() -> Result<(), Error> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let directory = Path::new(
        arguments
            .first()
            .ok_or("usage: sampling_audit OUT_DIR [CONFIG]")?,
    );
    std::fs::create_dir_all(directory)?;
    let summary = baseline(directory)?;
    mirror(directory)?;
    colors(directory)?;
    stripe(directory)?;
    aspects(directory)?;
    let trimming = trimming(directory)?;
    let performance = performance(directory)?;
    println!("case,{STATS_COLUMNS}\n{summary}");
    println!("border trimming:\n{trimming}");
    if let Some(config) = arguments.get(1) {
        println!("configured room:\n{}", configured(directory, Path::new(config))?);
    }
    println!("{performance}");
    Ok(())
}
