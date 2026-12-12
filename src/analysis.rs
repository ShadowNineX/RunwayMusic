//! Spectral-flux onset detection, tuned to feel like Neodash's own beat gates.
//!
//! The game itself uses offline `UOnsetNRT` curves with a `musicParameters` row
//! (`onsetInterval`, `onsetStrengthThreshold`, `loudnessNormalizedThreshold`,
//! plus softer "softbeat" gates). We cannot pre-analyse arbitrary system audio,
//! so this module reproduces the same shape in real time: FFT magnitudes,
//! half-wave-rectified spectral flux, an adaptive mean+k·σ threshold, a minimum
//! interval, and a loudness gate.

use std::sync::Arc;

use rustfft::{num_complex::Complex32, Fft, FftPlanner};

use crate::frame::{BeatFrame, NUM_BANDS};

/// FFT window size (~23 ms at 44.1 kHz).
pub const WINDOW: usize = 1024;
/// Hop size (~11.6 ms at 44.1 kHz).
pub const HOP: usize = 256;

/// Tunables exposed to the CLI / future config.
#[derive(Clone, Debug)]
pub struct AnalyzerConfig {
    /// Ignore beats closer together than this (game uses 100–500 ms).
    pub min_beat_interval: std::time::Duration,
    /// Adaptive threshold multiplier on the local standard deviation.
    pub threshold_sigma: f32,
    /// Absolute flux floor so silence cannot trigger.
    pub flux_floor: f32,
    /// Broadband RMS floor so quiet passages cannot trigger.
    pub rms_floor: f32,
    /// How many hops of flux history feed the adaptive threshold (~0.5 s).
    pub history_len: usize,
    /// First Constant-Q band centre, matching `StartingFrequency`.
    pub cqt_start_hz: f32,
    /// Total Constant-Q bands (`NumBands`, 1..96 in the shipped settings).
    pub cqt_bands: u32,
    /// Bands per octave (`NumBandsPerOctave`).
    pub cqt_per_octave: f32,
    /// Display gain; the game divides each sampled CQT band by 2.
    pub band_gain: f32,
    /// Loudness analysis window, matching LoudnessNRT's MinimumFrequency.
    pub loudness_low_hz: f32,
    /// Loudness analysis window, matching LoudnessNRT's MaximumFrequency (8000 in
    /// the shipped NRT_loudness asset).
    pub loudness_high_hz: f32,
    /// LoudnessNRT noise floor (dBFS) used to normalise loudness to 0..1.
    pub noise_floor_db: f32,
    /// Normalised loudness gate for a beat (0..1).
    pub loudness_gate: f32,
}

impl Default for AnalyzerConfig {
    fn default() -> Self {
        Self {
            min_beat_interval: std::time::Duration::from_millis(340),
            threshold_sigma: 2.0,
            flux_floor: 0.020,
            rms_floor: 0.005,
            history_len: 43,
            cqt_start_hz: 40.0,
            cqt_bands: 48,
            cqt_per_octave: 12.0,
            band_gain: 0.5,
            loudness_low_hz: 20.0,
            loudness_high_hz: 8_000.0,
            noise_floor_db: -60.0,
            loudness_gate: 0.80,
        }
    }
}

impl AnalyzerConfig {
    /// Defaults with optional environment overrides, so the detector can be
    /// tuned against real music without rebuilding:
    ///
    /// * `RUNWAY_MUSIC_MIN_INTERVAL_MS` (20..1000)
    /// * `RUNWAY_MUSIC_SIGMA` (0.5..5)
    /// * `RUNWAY_MUSIC_FLUX_FLOOR` (0.0005..0.2)
    /// * `RUNWAY_MUSIC_RMS_FLOOR` (0.0002..0.2)
    /// * `RUNWAY_MUSIC_HISTORY` (8..200)
    pub fn from_env() -> Self {
        let mut config = Self::default();

        // `RUNWAY_MUSIC_FEEL=game` approximates the shipped per-song gates
        // (about one pulse per second on a four-on-the-floor track); the default
        // `musical` follows the actual beat grid (125 BPM -> ~2 pulses/s).
        if std::env::var("RUNWAY_MUSIC_FEEL")
            .map(|value| value.eq_ignore_ascii_case("game"))
            .unwrap_or(false)
        {
            config.min_beat_interval = std::time::Duration::from_millis(480);
            config.loudness_gate = 0.88;
            config.threshold_sigma = 2.15;
        }

        if let Some(value) = parse_env::<u64>("RUNWAY_MUSIC_MIN_INTERVAL_MS")
            .filter(|value| (20..=1000).contains(value))
        {
            config.min_beat_interval = std::time::Duration::from_millis(value);
        }
        if let Some(value) =
            parse_env::<f32>("RUNWAY_MUSIC_SIGMA").filter(|value| (0.5..=5.0).contains(value))
        {
            config.threshold_sigma = value;
        }
        if let Some(value) = parse_env::<f32>("RUNWAY_MUSIC_FLUX_FLOOR")
            .filter(|value| (0.0005..=0.2).contains(value))
        {
            config.flux_floor = value;
        }
        if let Some(value) = parse_env::<f32>("RUNWAY_MUSIC_RMS_FLOOR")
            .filter(|value| (0.0002..=0.2).contains(value))
        {
            config.rms_floor = value;
        }
        if let Some(value) =
            parse_env::<usize>("RUNWAY_MUSIC_HISTORY").filter(|value| (8..=200).contains(value))
        {
            config.history_len = value;
        }
        if let Some(value) = parse_env::<f32>("RUNWAY_MUSIC_CQT_START_HZ")
            .filter(|value| (10.0..=2_000.0).contains(value))
        {
            config.cqt_start_hz = value;
        }
        if let Some(value) =
            parse_env::<u32>("RUNWAY_MUSIC_CQT_BANDS").filter(|value| (8..=96).contains(value))
        {
            config.cqt_bands = value;
        }
        if let Some(value) = parse_env::<f32>("RUNWAY_MUSIC_CQT_PER_OCTAVE")
            .filter(|value| (1.0..=24.0).contains(value))
        {
            config.cqt_per_octave = value;
        }
        if let Some(value) =
            parse_env::<f32>("RUNWAY_MUSIC_BAND_GAIN").filter(|value| (0.05..=4.0).contains(value))
        {
            config.band_gain = value;
        }
        if let Some(value) = parse_env::<f32>("RUNWAY_MUSIC_LOUDNESS_GATE")
            .filter(|value| (0.0..=1.0).contains(value))
        {
            config.loudness_gate = value;
        }

        config
    }
}

fn parse_env<T: std::str::FromStr>(name: &str) -> Option<T> {
    std::env::var(name).ok()?.trim().parse().ok()
}

/// Converts a stream of mono samples into [`BeatFrame`]s.
pub struct Analyzer {
    sample_rate: f32,
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    pending: Vec<f32>,
    prev_magnitude: Vec<f32>,
    flux_history: Vec<f32>,
    band_bins: [(usize, usize); NUM_BANDS],
    loud_bins: (usize, usize),
    /// Adaptive per-band peak (dB) used to normalise like ConstantQNRT does
    /// against the loudest content it has seen.
    band_peak_db: [f32; NUM_BANDS],
    /// Adaptive loudness peak (dB) for LoudnessNRT-style 0..1 normalisation.
    loudness_peak_db: f32,
    config: AnalyzerConfig,
    /// Sample position of the last accepted beat, in stream time.
    last_beat_sample: Option<u64>,
    /// Samples consumed so far. Audio time, not wall-clock time, so a burst of
    /// frames from a slow reader still respects the minimum beat interval.
    samples_processed: u64,
    /// `min_beat_interval` expressed in samples.
    min_beat_samples: u64,
    seq: u32,
}

impl Analyzer {
    pub fn new(sample_rate: u32, config: AnalyzerConfig) -> Self {
        let mut planner = FftPlanner::new();
        let fft = planner.plan_fft_forward(WINDOW);

        let window = (0..WINDOW)
            .map(|i| {
                let x = std::f32::consts::TAU * i as f32 / (WINDOW as f32 - 1.0);
                0.5 - 0.5 * x.cos() // Hann
            })
            .collect();

        let bin_hz = sample_rate as f32 / WINDOW as f32;
        let loud_lo = ((config.loudness_low_hz / bin_hz).round() as usize).clamp(1, WINDOW / 2 - 1);
        let loud_hi =
            ((config.loudness_high_hz / bin_hz).round() as usize).clamp(loud_lo + 1, WINDOW / 2);
        // radio_C samples the Constant-Q array at `i * (bands - 1) / 7` for the
        // eight display slots (integer division), then divides each value by 2.
        // Reproduce the same centres over a Constant-Q geometry so every display
        // band listens to the same part of the spectrum as the game.
        let mut band_bins = [(0usize, 0usize); NUM_BANDS];
        let bands = config.cqt_bands.max(2) as usize;
        // radio_C computes `stride = (bands - 1) / 7` with integer division and
        // then indexes `i * stride`, so mirror that exactly.
        let stride = bands.saturating_sub(1) / (NUM_BANDS - 1);
        for (band, slot) in band_bins.iter_mut().enumerate() {
            let cqt_index = (band * stride) as f32;
            let center = config.cqt_start_hz * 2.0f32.powf(cqt_index / config.cqt_per_octave);
            let half_width = center * (2.0f32.powf(1.0 / config.cqt_per_octave) - 1.0) * 0.75;
            let b0 = (((center - half_width) / bin_hz).round() as usize).clamp(1, WINDOW / 2 - 2);
            let b1 = (((center + half_width) / bin_hz).round() as usize).clamp(b0 + 1, WINDOW / 2);
            *slot = (b0, b1);
        }

        Self {
            sample_rate: sample_rate as f32,
            fft,
            window,
            pending: Vec::with_capacity(WINDOW * 2),
            prev_magnitude: vec![0.0; WINDOW / 2],
            flux_history: Vec::with_capacity(config.history_len),
            band_bins,
            loud_bins: (loud_lo, loud_hi),
            band_peak_db: [-20.0; NUM_BANDS],
            loudness_peak_db: -20.0,
            min_beat_samples: (config.min_beat_interval.as_secs_f64() * sample_rate as f64).round()
                as u64,
            config,
            last_beat_sample: None,
            samples_processed: 0,
            seq: 0,
        }
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// Push mono samples; returns one frame per completed hop.
    pub fn push(&mut self, mono: &[f32]) -> Vec<BeatFrame> {
        self.pending.extend_from_slice(mono);

        let mut frames = Vec::new();
        while self.pending.len() >= WINDOW {
            let block: Vec<f32> = self.pending[..WINDOW].to_vec();
            frames.push(self.analyse(&block));
            self.pending.drain(..HOP);
        }
        frames
    }

    fn analyse(&mut self, block: &[f32]) -> BeatFrame {
        // Broadband level.
        let mut sum_sq = 0.0f32;
        let mut peak = 0.0f32;
        for s in block {
            let a = s.abs();
            if a > peak {
                peak = a;
            }
            sum_sq += s * s;
        }
        let rms = (sum_sq / block.len() as f32).sqrt();

        // Windowed FFT.
        let mut buffer: Vec<Complex32> = block
            .iter()
            .zip(&self.window)
            .map(|(s, w)| Complex32::new(s * w, 0.0))
            .collect();
        self.fft.process(&mut buffer);

        let half = WINDOW / 2;
        let scale = 2.0 / WINDOW as f32;
        let magnitude: Vec<f32> = buffer[..half].iter().map(|c| c.norm() * scale).collect();

        // Band-limited loudness, mirroring LoudnessNRT on `NRT_loudness`
        // (MinimumFrequency 20 Hz, MaximumFrequency 8000 Hz, noise floor -60 dB).
        let (loud_lo, loud_hi) = self.loud_bins;
        let band_energy: f32 = magnitude[loud_lo..loud_hi].iter().map(|m| m * m).sum();
        let loudness_db = 20.0 * band_energy.sqrt().max(1.0e-9).log10();
        // LoudnessNRT normalises against the loudest content it has analysed,
        // not absolute dBFS, so use an adaptive peak with a slow release.
        self.loudness_peak_db = self.loudness_peak_db.max(loudness_db) - 0.00002;
        let floor_db = -90.0f32;
        let span = (self.loudness_peak_db - floor_db).max(20.0);
        let loudness = ((loudness_db - floor_db) / span).clamp(0.0, 1.0);

        // Half-wave rectified spectral flux over the music band (20 Hz - 8 kHz,
        // the same window LoudnessNRT analyses). Ignoring >8 kHz stops hi-hats
        // and cymbal noise from registering as extra beats.
        let mut flux = 0.0f32;
        for index in loud_lo..loud_hi {
            let d = magnitude[index] - self.prev_magnitude[index];
            if d > 0.0 {
                flux += d;
            }
        }
        self.prev_magnitude[..half].copy_from_slice(&magnitude);

        // Adaptive threshold from recent flux.
        let history = &self.flux_history;
        let (mean, std) = if history.is_empty() {
            (0.0, 0.0)
        } else {
            let n = history.len() as f32;
            let mean = history.iter().sum::<f32>() / n;
            let var = history.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / n;
            (mean, var.sqrt())
        };
        let threshold = mean + self.config.threshold_sigma * std;

        if self.flux_history.len() >= self.config.history_len {
            self.flux_history.remove(0);
        }
        self.flux_history.push(flux);

        let interval_ok = self
            .last_beat_sample
            .map(|t| self.samples_processed.saturating_sub(t) >= self.min_beat_samples)
            .unwrap_or(true);
        // `threshold > 0` also skips the first hop, when there is no flux
        // history yet and the "adaptive" threshold is still zero.
        let candidate = threshold > 0.0
            && flux > threshold.max(self.config.flux_floor)
            && rms > self.config.rms_floor
            && loudness >= self.config.loudness_gate
            && interval_ok;

        let strength = if threshold > 0.0 {
            flux / threshold
        } else {
            0.0
        };
        if candidate {
            self.last_beat_sample = Some(self.samples_processed);
        }

        // Log bands as a 0..1 energy.
        let mut bands = [0.0f32; NUM_BANDS];
        for (band, (b0, b1)) in self.band_bins.iter().enumerate() {
            let slice = &magnitude[*b0..*b1];
            let mean = slice.iter().sum::<f32>() / slice.len() as f32;
            let db = 20.0 * mean.max(1.0e-9).log10();
            self.band_peak_db[band] = self.band_peak_db[band].max(db) - 0.00002;
            let span = (self.band_peak_db[band] + 90.0).max(20.0);
            let normalised = ((db + 90.0) / span).clamp(0.0, 1.0);
            // radio_C divides each sampled Constant-Q band by 2.
            bands[band] = normalised * self.config.band_gain;
        }

        self.seq = self.seq.wrapping_add(1);
        let frame = BeatFrame {
            seq: self.seq,
            t_ms: (self.samples_processed * 1_000 / self.sample_rate as u64) as u32,
            beat: candidate,
            beat_strength: strength,
            rms: rms.min(1.0),
            peak: peak.min(1.0),
            flux,
            bands,
        };
        self.samples_processed += HOP as u64;
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(sample_rate: u32, hz: f32, seconds: f32, amp: f32) -> Vec<f32> {
        let n = (sample_rate as f32 * seconds) as usize;
        (0..n)
            .map(|i| amp * (std::f32::consts::TAU * hz * i as f32 / sample_rate as f32).sin())
            .collect()
    }

    /// A kick drum every 250 ms should produce beats at roughly 4 Hz.
    #[test]
    fn detects_periodic_kicks() {
        let sr = 48_000;
        let mut analyzer = Analyzer::new(sr, AnalyzerConfig::default());
        let mut beats = Vec::new();

        for step in 0..4 * 20 {
            // 20 x 50 ms chunks
            let mut chunk = vec![0.0f32; (sr / 20) as usize];
            if step % 8 == 0 {
                // 55 Hz decaying thump every 400 ms (150 BPM quarter notes)
                for (i, s) in chunk.iter_mut().take((sr / 20) as usize).enumerate() {
                    let t = i as f32 / sr as f32;
                    *s = (std::f32::consts::TAU * 55.0 * t).sin() * (-t * 40.0).exp() * 0.9;
                }
            }
            for frame in analyzer.push(&chunk) {
                if frame.beat {
                    beats.push(frame.t_ms);
                }
            }
        }
        // 4 s at 2.5 kicks/s -> 10 kicks; require most of them.
        assert!(beats.len() >= 8, "beats: {beats:?}");
    }

    #[test]
    fn silence_never_marks_beats() {
        let mut analyzer = Analyzer::new(48_000, AnalyzerConfig::default());
        let quiet = vec![0.0f32; 48_000];
        let beats = analyzer.push(&quiet).into_iter().filter(|f| f.beat).count();
        assert_eq!(beats, 0);
    }

    #[test]
    fn bands_see_a_tone_at_a_sampled_cqt_centre() {
        // With the default CQT geometry (40 Hz, 96 bands, 12/octave) radio_C
        // samples band indices 0, 13, 27, 40, 54, 67, 81, 95; display slot 6 is
        // centred near 4305 Hz.
        let mut analyzer = Analyzer::new(48_000, AnalyzerConfig::default());
        // Slot 6 samples CQT index 36 -> 40 Hz * 2^(36/12) = 320 Hz.
        let tone = sine(48_000, 320.0, 0.5, 0.5);
        let frames = analyzer.push(&tone);
        let last = frames.last().expect("frames");
        let peak_band = last
            .bands
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(index, _)| index)
            .expect("bands");
        assert_eq!(peak_band, 6, "bands: {:?}", last.bands);
    }
}
