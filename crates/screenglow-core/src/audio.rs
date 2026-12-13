//! Shared playback-audio analysis: block levels, onset detection and the effect envelope.
//!
//! One [`AudioEngine`] analyzes the default playback output for the whole room. Its
//! envelope modulates intensity through [`boost`], which preserves RGB ratios.

/// Level of one block of playback PCM.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioBlock {
    /// Root mean square in full-scale units (0–1).
    pub rms: f64,
    /// Absolute peak in full-scale units (0–1).
    pub peak: f64,
    /// Block duration in seconds.
    pub seconds: f64,
}

impl AudioBlock {
    /// Analyzes interleaved signed 16-bit little-endian PCM.
    ///
    /// RMS is `sqrt(sum(s²)/n)/32768` and peak is `max(max(s), -min(s))/32768`.
    pub fn from_s16le(pcm: &[u8], seconds: f64) -> Self {
        let mut squares: i64 = 0;
        let mut high = i32::MIN;
        let mut low = i32::MAX;
        let mut count: usize = 0;
        for pair in pcm.chunks_exact(2) {
            let sample = i32::from(i16::from_le_bytes([pair[0], pair[1]]));
            squares += i64::from(sample * sample);
            high = high.max(sample);
            low = low.min(sample);
            count += 1;
        }
        if count == 0 {
            return Self {
                rms: 0.0,
                peak: 0.0,
                seconds,
            };
        }
        #[expect(
            clippy::cast_precision_loss,
            reason = "a 10 ms block sum stays far below 2^53"
        )]
        let mean = squares as f64 / count as f64;
        Self {
            rms: mean.sqrt() / 32768.0,
            peak: f64::from(high.max(-low)) / 32768.0,
            seconds,
        }
    }
}

/// Adaptive onset detector and attack/decay envelope.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioEngine {
    background: f64,
    previous: f64,
    level: f64,
    envelope: f64,
    target: f64,
    hold: f64,
    age: f64,
    since_onset: f64,
}

impl Default for AudioEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioEngine {
    /// A fresh engine; the first block seeds the adaptive baseline.
    pub fn new() -> Self {
        Self {
            background: 0.0,
            previous: 0.0,
            level: 0.0,
            envelope: 0.0,
            target: 0.0,
            hold: 0.0,
            age: 0.0,
            since_onset: 1.0,
        }
    }

    /// Feeds one block with the user's sensitivity (0–1) and decay time in seconds.
    pub fn process(&mut self, block: AudioBlock, sensitivity: f64, decay: f64) {
        let AudioBlock {
            rms,
            peak,
            seconds: dt,
        } = block;
        if self.age == 0.0 {
            self.background = rms;
            self.previous = rms;
        }
        self.age += dt;
        self.since_onset += dt;
        let level_tau = if rms > self.level { 0.04 } else { 0.18 };
        self.level += (rms - self.level) * (1.0 - (-dt / level_tau).exp());
        let floor = self.background.max(0.008);
        let ratio = 2.8 - 1.55 * sensitivity;
        let rise = rms - self.previous;
        let transient = rms > floor * ratio && rise > (floor * 0.22).max(0.012);
        let peak_onset = peak > (floor * (4.5 - 2.0 * sensitivity)).max(0.10)
            && rms > (floor * 1.15).max(0.02)
            && rise > (floor * 0.16).max(0.009);
        if self.age >= 0.15 && self.since_onset >= 0.70 && (transient || peak_onset) {
            let contrast = (rms / (floor * ratio)).max(peak / (floor * 4.0).max(0.10));
            self.target = (0.50 + 0.28 * contrast).min(1.0);
            self.hold = 0.055;
            self.since_onset = 0.0;
        }
        self.hold -= dt;
        if self.hold <= 0.0 {
            self.target *= (-dt / decay).exp();
        }
        self.envelope += (self.target - self.envelope) * (1.0 - (-dt / 0.030).exp());
        self.background += (rms - self.background) * (1.0 - (-dt / 1.15).exp());
        self.previous += (rms - self.previous) * (1.0 - (-dt / 0.055).exp());
    }

    /// The effect envelope from 0 to 1.
    pub fn envelope(&self) -> f64 {
        self.envelope
    }

    /// The current onset target.
    pub fn target(&self) -> f64 {
        self.target
    }

    /// The RMS follower.
    pub fn level(&self) -> f64 {
        self.level
    }

    /// The adaptive baseline.
    pub fn background(&self) -> f64 {
        self.background
    }

    /// Seconds since the last onset.
    pub fn since_onset(&self) -> f64 {
        self.since_onset
    }

    /// Seconds of audio processed; zero before the first block.
    pub fn age(&self) -> f64 {
        self.age
    }

    /// Level meter mapping -60…0 dBFS to 0…1.
    pub fn meter(&self) -> f64 {
        ((20.0 * self.level.max(0.001).log10() + 60.0) / 60.0).clamp(0.0, 1.0)
    }
}

/// Scales a color by `gain` without changing its hue, limited by the brightest channel.
pub fn boost(color: [f64; 3], gain: f64) -> [f64; 3] {
    let maximum = color[0].max(color[1]).max(color[2]);
    if maximum <= 0.0 || gain <= 1.0 {
        return color;
    }
    let scale = gain.min(255.0 / maximum);
    [color[0] * scale, color[1] * scale, color[2] * scale]
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Feeder(AudioEngine);

    impl Feeder {
        fn feed(&mut self, rms: f64, peak: f64, count: usize) -> f64 {
            for _ in 0..count {
                self.0.process(
                    AudioBlock {
                        rms,
                        peak,
                        seconds: 0.01,
                    },
                    0.55,
                    0.28,
                );
            }
            self.0.envelope()
        }
    }

    /// Port of `AudioTests.test_onset_rises_smoothly_and_steady_audio_settles`.
    #[test]
    fn test_onset_rises_smoothly_and_steady_audio_settles() {
        let mut feeder = Feeder(AudioEngine::new());
        feeder.feed(0.02, 0.04, 90);
        let first = feeder.feed(0.40, 0.65, 1);
        assert!(first > 0.0);
        assert!(first < 0.5);
        assert!(feeder.feed(0.40, 0.65, 5) > 0.7);
        assert!(feeder.feed(0.40, 0.65, 160) < 0.01);
        assert!(feeder.0.meter() > 0.7);
    }

    /// Port of `AudioTests.test_short_peak_and_refractory_period`.
    #[test]
    fn test_short_peak_and_refractory_period() {
        let mut feeder = Feeder(AudioEngine::new());
        feeder.feed(0.02, 0.04, 90);
        assert!(feeder.feed(0.038, 0.55, 1) > 0.0);
        feeder.feed(0.02, 0.04, 22);
        let target = feeder.0.target();
        feeder.feed(0.25, 0.6, 1);
        assert!(feeder.0.target() < target);
    }

    /// Port of `AudioTests.test_startup_on_steady_sound_has_no_flash`.
    #[test]
    fn test_startup_on_steady_sound_has_no_flash() {
        let mut feeder = Feeder(AudioEngine::new());
        assert_eq!(feeder.feed(0.38, 0.6, 150), 0.0);
    }

    /// Port of `AudioTests.test_gain_preserves_color_and_black`.
    #[test]
    fn test_gain_preserves_color_and_black() {
        assert_eq!(boost([0.0, 0.0, 0.0], 2.0), [0.0, 0.0, 0.0]);
        let boosted = boost([100.0, 50.0, 25.0], 3.0);
        for (actual, expected) in boosted.iter().zip([255.0, 127.5, 63.75]) {
            assert!((actual - expected).abs() < 1e-7);
        }
        assert_eq!(boost([255.0, 150.0, 100.0], 2.0), [255.0, 150.0, 100.0]);
    }

    #[test]
    fn pcm_levels_match_reference_formula() {
        let samples: [i16; 4] = [100, -300, 200, -32768];
        let pcm: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let block = AudioBlock::from_s16le(&pcm, 0.01);
        let expected_rms =
            ((100.0_f64.powi(2) + 300.0_f64.powi(2) + 200.0_f64.powi(2) + 32768.0_f64.powi(2)) / 4.0).sqrt()
                / 32768.0;
        assert_eq!(block.rms, expected_rms);
        assert_eq!(block.peak, 1.0);
    }
}
