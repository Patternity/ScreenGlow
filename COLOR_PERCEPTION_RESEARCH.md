# ScreenGlow color perception research

The current SDR pipeline already favors chromatic pixels. The most useful next experiment is a bounded accent enhancement before temporal smoothing, combined with an independently adjustable shadow curve. The production pipeline and defaults were preserved. All results below are digital measurements from synthetic SDR input.

## Where the image loses color and contrast

| Stage | Current behavior | Consequence |
| --- | --- | --- |
| Capture and reduction | Linux XRender and Windows D3D11 produce small SDR RGB frames, normally 128×72. | Resampling can mix a small object with its surroundings before the sampler sees it. The pipeline has no HDR metadata or measured lamp luminance. |
| Sampling (`sampling.rs`) | Stride-two sampling, left/center/right × up to nine vertical bands, plus full-frame equivalents. For 8-bit RGB, weight is `0.25 + 0.75 * max(R,G,B)/255 + 1.5 * (max-min)/255`. Channel averages are in encoded sRGB. | White still contributes weight 1. A full red pixel contributes 2.5. A sufficiently large neutral background still dilutes the red. Very small features can fall between samples. Outer dark rows can be trimmed as letterboxing, which also affects genuine dark framing. |
| Spatial mixing (`projection.rs`, `spatial.rs`) | Baked taps mix nearby bands and L/C/R/ambient cells. Physical spread can use both band and global ambient, each derived from regional colors. Local emitters can add another color blend. | Neutral ambient raises dark samples and dilutes colorful ones. Opposing hues can cancel when mixed. Existing HSV saturation adjustment acts on the resulting color and cannot recover the original hues. |
| Temporal smoothing and layers (`compositor.rs`) | The base uses an exponential time coefficient `1 - exp(-dt/tau)`. Audio and decorative layers precede events and manual override. | Rapid switches between opposing hues can produce a briefly muted intermediate color. Smoothing converges to the same value for a static input. |
| Encoding and hardware (`protocol.rs`) | LunaLight commands quantize HSV. The single-color command has a 1% minimum value. Segmented frames can encode zero. User brightness and distance gain already constrain drive. | Quantization matters near black and near neutral. The firmware transfer curve, minimum visible light and optical color were not measured. A digitally higher saturation value cannot establish perceived brightness. |

A linear-light mean answers a different question from accent selection. It preserves energy when mixing light, so high-luminance samples can have more influence after encoding. For the tested small red object against white, the linear mean was visibly paler in the digital swatch than both the encoded mean and the production sampler.

## Experiment

[Source frames and output swatches](docs/results/color-perception/comparison.png) · [SVG](docs/results/color-perception/comparison.svg) · [RGB and HSV results](docs/results/color-perception/points.csv) · [Motion trace](docs/results/color-perception/motion.csv) · [Timing](docs/results/color-perception/timing.csv)

The plate has six synthetic source frames and nine output points per method. The points use the production Physical projection taps on a 3×3 grid with a fixed screen and fixed geometry. This isolates color sampling and tone. The experiment excludes real capture, smoothing, audio, emitter mixing, BLE and optical output. Alternative samplers use stride-two sampling and fixed full-frame bands with letterbox cropping disabled. Stock and Shadow curve use the production crop. The dark-scene stock/alternative comparisons therefore include a crop difference. Stock versus Shadow curve isolates the tone operation.

| Method | Result and trade-off | Median / p95, µs |
| --- | --- | ---: |
| ScreenGlow | Current chroma and peak weighted encoded mean. Retains some accents. | 11.1 / 13.5 |
| Mean sRGB | Equal-weight encoded mean. Neutral areas dilute sparse accents. | 29.8 / 31.4 |
| Mean linear | Decode with LUT, mean in linear RGB, encode before spatial taps. This is a sampling comparison with the same encoded spatial mix. | 32.4 / 36.2 |
| Saturation weight | `1 + 7*S`. Strong accents. HSV saturation can favor dark, low-energy colors. | 31.9 / 39.9 |
| Chroma weight | `1 + 7*(max-min)/255`. Similar accent retention with weaker emphasis on dark chromatic noise. | 31.4 / 34.8 |
| Luminance weight | `0.1 + Y'/255`, using encoded Rec.709 coefficients. Prioritizes bright areas and was least saturated on the red-on-white sample. | 30.7 / 30.9 |
| Dominant hue | Six chromatic bins with minimum support. High saturation and discontinuous winner changes. | 31.6 / 64.3 |
| Shadow curve | Stock palette, then ratio-preserving peak curve with threshold 12 and power 1.45. Keeps full-scale highlights. | 11.3 / 11.4 |
| Selective accents | Bounded chromatic contribution gated by coverage, signal and agreement, plus dark-area protection and the same shadow curve. | 31.9 / 39.6 |

Each timing uses 150 warmed release evaluations (25 × six frames) on this Linux host. The interval includes sampling and evaluation of nine reused baked taps. Experimental samplers share one comparison implementation, so the timings compare these implementations and do not isolate the cost of each weight formula. No allocation profiling was performed.

### Representative center point

| Scene | Stock | Linear mean | Dominant hue | Shadow only | Selective accents |
| --- | --- | --- | --- | --- | --- |
| White with small red object | `#F37172` | `#F4C3C3` | `#F22325` | `#ED6E6F` | `#EC383A` |
| Gray with blue and green | `#1A8894` | `#40A2AD` | `#0F3FEA` | `#14656E` | `#11656D` |
| Black with bright lights | `#111111` | `#554655` | `#35A6F6` | `#010101` | `#2D2D29` |
| Pastels | `#D9E6D6` | `#D9E6D6` | `#D9E6D6` | `#CDDACB` | `#CDDACB` |
| Competing hues | `#5F6484` | `#8D8BA5` | `#3237E7` | `#42465B` | `#42465B` |
| Neutral ramp | `#848484` | `#848484` | `#838383` | `#5B5B5B` | `#5B5B5B` |

The red-on-white center reached HSV saturation 0.763 with Selective accents, up from 0.535 in stock. All neutral ramp points remained achromatic. The accent prototype is still too bright at the center of the dark test relative to stock, even with its dark-area guard. Shadow-only cleanly separated those two effects. In a separate 17-frame test with a red/green boundary moving one pixel per frame, the maximum adjacent-frame RGB channel jump on the 0–255 scale was 10 for the encoded mean, 12 for Selective accents and 200 for Dominant hue. This measures a controlled transition before smoothing. It does not characterize arbitrary motion or hue stability in real video.

## Proposed controls and integration

- **Color Vibrance** controls confidence-gated accent strength. At zero, use the existing path exactly. Measure accent support by sampled area, apply a smooth coverage ramp, and reduce the boost when chromatic voters disagree. Avoid hard hue winners. Compute ambient from the natural palette so isolated accents do not tint the entire room. This ambient separation is a follow-up to the prototype.
- **Shadow Depth** separately controls a ratio-preserving black threshold and toe curve. Keep full-scale input anchored at full scale. Make it an advanced control if the main UI needs one slider. Combining it with Vibrance forces brighter pastels and darker neutral scenes to move with accent strength.
- Reuse the production crop and baked taps for both palettes in a follow-up. Apply tone to screen-derived base light before smoothing and before event or manual layers. Use a short attack/release on accent confidence only if controlled motion and video show flicker. Keep the lamp brightness limit and explicitly specified event colors intact.
- Keep color settings out of geometry signatures. Reuse fixed sampler scratch space and consider a small 8-bit tone LUT if measurements on the integrated pipeline warrant it. Label this as SDR color enhancement.

For a lamp A/B session, match brightness and geometry across modes and compare natural, vibrance-only, shadows-only and combined output. Include neutral daylight, skin tones, sparse highlights and moving saturated objects. Physical perception, firmware behavior near black and real-video temporal stability remain unverified.

## Reproduce

```sh
cargo run --locked --release -p screenglow-core --example color_research -- docs/results/color-perception
ffmpeg -y -i docs/results/color-perception/comparison.svg -frames:v 1 docs/results/color-perception/comparison.png
```
