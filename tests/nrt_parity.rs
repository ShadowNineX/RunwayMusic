//! Manual parity check against the game's cooked `NRT_constant_*` data.
//!
//! Needs two generated inputs (see `docs/` / README "Analyzer mapping"):
//!   * a mono 48 kHz f32 stream of the decoded song (`NRT_RAW`)
//!   * a CSV of the eight `radio_C` display bands in dB per 10 ms frame (`NRT_CSV`),
//!     first line `# max <m0>,...,<m7>`
//!
//! Run with:
//!   $env:NRT_RAW='...\showdown90.f32'; $env:NRT_CSV='...\showdown_nrt.csv'
//!   cargo test --test nrt_parity -- --ignored --nocapture

use std::fs;

use runway_music::analysis::{Analyzer, AnalyzerConfig};

fn pearson(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len() as f32;
    let ma = a.iter().sum::<f32>() / n;
    let mb = b.iter().sum::<f32>() / n;
    let mut num = 0.0f32;
    let mut da = 0.0f32;
    let mut db = 0.0f32;
    for (x, y) in a.iter().zip(b) {
        num += (x - ma) * (y - mb);
        da += (x - ma) * (x - ma);
        db += (y - mb) * (y - mb);
    }
    num / (da.sqrt() * db.sqrt())
}

#[test]
#[ignore = "manual parity check against cooked NRT data"]
fn bands_track_the_game_analysis() {
    let raw_path = std::env::var("NRT_RAW").expect("set NRT_RAW");
    let csv_path = std::env::var("NRT_CSV").expect("set NRT_CSV");

    let raw = fs::read(&raw_path).expect("read raw f32");
    #[allow(clippy::chunks_exact_to_as_chunks)]
    let samples: Vec<f32> = raw
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect();

    let csv = fs::read_to_string(&csv_path).expect("read csv");
    let mut lines = csv.lines();
    let max_line = lines.next().expect("header");
    let maxima: Vec<f32> = max_line
        .trim_start_matches("# max ")
        .split(',')
        .map(|value| value.trim().parse().expect("max"))
        .collect();
    let rows: Vec<(f32, [f32; 8])> = lines
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let mut parts = line.split(',');
            let t: f32 = parts.next().unwrap().trim().parse().unwrap();
            let mut db = [0.0f32; 8];
            for (band, slot) in db.iter_mut().enumerate() {
                *slot = parts
                    .next()
                    .unwrap_or_else(|| panic!("band {band}"))
                    .trim()
                    .parse()
                    .unwrap();
            }
            (t, db)
        })
        .collect();
    assert!(!rows.is_empty(), "no NRT rows");

    let analyzer = Analyzer::new(48_000, AnalyzerConfig::default());
    let mut analyzer = analyzer;
    let frames = analyzer.push(&samples);
    assert!(!frames.is_empty(), "no analyser frames");

    // Align by timestamp: NRT rows are 10 ms apart starting at rows[0].0.
    let t0 = rows[0].0;
    let mut ours = vec![Vec::<f32>::new(); 8];
    let mut theirs = vec![Vec::<f32>::new(); 8];

    for frame in &frames {
        let seconds = frame.t_ms as f32 / 1000.0;
        let index = ((seconds - t0) / 0.01).round();
        if index < 0.0 {
            continue;
        }
        let index = index as usize;
        if index >= rows.len() {
            break;
        }
        let (_, db) = rows[index];
        for band in 0..8 {
            // Game: CQT dB normalised against the per-band max over the analysis,
            // then divided by 2 by radio_C.
            let span = (maxima[band] + 90.0).max(20.0);
            let game = ((db[band] + 90.0) / span).clamp(0.0, 1.0) * 0.5;
            ours[band].push(frame.bands[band]);
            theirs[band].push(game);
        }
    }

    let mut results = [0.0f32; 8];
    for band in 0..8 {
        results[band] = pearson(&ours[band], &theirs[band]);
        println!(
            "band {band}: corr={:.3} ours_mean={:.3} game_mean={:.3}",
            results[band],
            ours[band].iter().sum::<f32>() / ours[band].len() as f32,
            theirs[band].iter().sum::<f32>() / theirs[band].len() as f32
        );
    }
    let mean = results.iter().sum::<f32>() / 8.0;
    println!("mean correlation {mean:.3}");
    assert!(mean > 0.5, "mean band correlation too low: {mean:.3}");
}
