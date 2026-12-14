# Color enhancement measurements

Results for [COLOR_ENHANCEMENT_REPORT.md](../../development/COLOR_ENHANCEMENT_REPORT.md). The research
baselines in `../color-perception/` were left unchanged.

| Path | Contents | Reproduce |
| --- | --- | --- |
| `integrated/points.csv`, `motion.csv`, `timing.csv` | The six research scenes through the production sampler, enhancer and Physical projection; 6 variants (Natural, Vibrance 50/100 %, Shadow 50/100 %, Both 100 %) | `cargo run --release -p screenglow-core --example color_enhancement` |
| `bench-core-physical-natural.txt` | Core benchmark, Physical model, sliders at 0 % | `SCREENGLOW_BENCH_PROJECTION=physical cargo bench -p screenglow-core --bench core` |
| `bench-core-physical-enhanced.txt` | Same with accent sampling and both sliders at 100 % | add `SCREENGLOW_BENCH_ENHANCE=1` |
| `capture-size/xvfb/quality.csv` | 128×72 / 256×144 / 512×288 XRender captures of 3440×1440 scenes on a private Xvfb; `native` and `box` (averaged back to 128×72) | `SCREENGLOW_ALLOW_ROOT_PAINT=1 DISPLAY=:97 cargo run --release -p screenglow-platform --example capture_size -- quality OUT_DIR` (private Xvfb only: it paints the root window) |
| `capture-size/xvfb/timing.csv`, `capture-size/nvidia-dp2/timing.csv` | Capture and sampling time, allocations and bytes per size; Xvfb and the real NVIDIA DP-2 output | `cargo run --release -p screenglow-platform --example capture_size -- timing OUT_DIR [OUTPUT\|-] [COUNT]` (read-only) |
| `ab-scenes/` | 3440×1440 test images and a moving-accent video used in the LunaLight A/B session | — |
| `tests-linux.txt`, `tests-windows-proton.txt` | `test result` lines of the final Linux run (158 passed) and the Windows executables under Proton 11 (153 passed) | `cargo test --locked --workspace` |
