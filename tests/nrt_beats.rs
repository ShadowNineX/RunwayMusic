//! Offline beat-parity check against the game's own gated onsets for one song.
//!
//! Inputs (env):
//!   NRT_RAW        mono 48 kHz f32 stream of the decoded song
//!   NRT_BEATS_CSV  one beat time (seconds) per line, produced by replaying the
//!                  song's `musicParameters` gates over the cooked NRT data
//!
//! Run:
//!   cargo test --test nrt_beats -- --ignored --nocapture

use std::fs;

use runway_music::analysis::{Analyzer, AnalyzerConfig};

#[test]
#[ignore = "manual beat-parity check against cooked NRT data"]
fn beats_track_the_game_gates() {
    let raw_path = std::env::var("NRT_RAW").expect("set NRT_RAW");
    let beats_path = std::env::var("NRT_BEATS_CSV").expect("set NRT_BEATS_CSV");

    let raw = fs::read(&raw_path).expect("read raw f32");
    #[allow(clippy::chunks_exact_to_as_chunks)]
    let samples: Vec<f32> = raw
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect();

    let reference: Vec<f32> = fs::read_to_string(&beats_path)
        .expect("read beats csv")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.trim().parse().expect("beat time"))
        .collect();
    assert!(!reference.is_empty(), "no reference beats");

    let mut analyzer = Analyzer::new(48_000, AnalyzerConfig::from_env());
    let frames = analyzer.push(&samples);
    let ours: Vec<f32> = frames
        .iter()
        .filter(|frame| frame.beat)
        .map(|frame| frame.t_ms as f32 / 1000.0)
        .collect();

    // Find the best global shift (encoder delay / start offset) first.
    let mut best_shift = 0.0f32;
    let mut best_hits = 0usize;
    let mut shift = -1.0f32;
    while shift <= 1.0f32 {
        let hits = ours
            .iter()
            .filter(|&&beat| {
                reference
                    .iter()
                    .any(|&reference_beat| (reference_beat - (beat + shift)).abs() <= 0.10)
            })
            .count();
        if hits > best_hits {
            best_hits = hits;
            best_shift = shift;
        }
        shift += 0.005;
    }
    println!(
        "ours first {:?} | game first {:?} | best shift {:.3}s hits {} | ref<=90s {}",
        ours.iter()
            .take(6)
            .map(|v| (v * 1000.0).round() / 1000.0)
            .collect::<Vec<_>>(),
        reference.iter().take(6).collect::<Vec<_>>(),
        best_shift,
        best_hits,
        reference.iter().filter(|&&t| t <= 90.0).count()
    );
    let ours: Vec<f32> = ours.iter().map(|beat| beat + best_shift).collect();

    let tolerance = 0.10f32;
    let mut matched_game = 0usize;
    let mut matched_ours = 0usize;
    for &beat in &ours {
        if reference
            .iter()
            .any(|&reference_beat| (reference_beat - beat).abs() <= tolerance)
        {
            matched_ours += 1;
        }
    }
    for &beat in &reference {
        if ours
            .iter()
            .any(|&our_beat| (our_beat - beat).abs() <= tolerance)
        {
            matched_game += 1;
        }
    }

    let precision = matched_ours as f32 / ours.len().max(1) as f32;
    let recall = matched_game as f32 / reference.len() as f32;
    let f1 = if precision + recall > 0.0 {
        2.0 * precision * recall / (precision + recall)
    } else {
        0.0
    };

    println!(
        "ours {} ({} matched) | game {} ({} matched) | precision {:.3} recall {:.3} f1 {:.3}",
        ours.len(),
        matched_ours,
        reference.len(),
        matched_game,
        precision,
        recall,
        f1
    );
    // Informational: "musical" feel follows every beat (F1 ~0.3 vs the game's\n    // sparser gate); `RUNWAY_MUSIC_FEEL=game` raises this substantially.\n    assert!(f1 > 0.2, "F1 too low: {f1:.3}");
}
