//! `runway-music` dev harness.
//!
//! Drives the same thread-owning engine the UE4SS bridge uses through the C
//! ABI: `runway_music_start` / `runway_music_poll` / `runway_music_stop`.
//! Beats are printed on stdout; `--file` mirrors the newest frame to a binary
//! file for tooling.
//!
//! ```text
//! runway-music [--file <path>] [--quiet] [--list] [--self-test]
//! ```

use std::error::Error;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use runway_music::analysis::HOP;
use runway_music::engine::{self, RunwayFrame};
use runway_music::frame::{BeatFrame, FRAME_LEN};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Wall-clock spacing between compact level/band lines (~10 per second).
const STATUS_INTERVAL: Duration = Duration::from_millis(100);

/// Poll cadence while no new frame is available.
const POLL_INTERVAL: Duration = Duration::from_millis(2);

struct Options {
    file: Option<PathBuf>,
    csv: Option<PathBuf>,
    quiet: bool,
    list: bool,
    self_test: bool,
    help: bool,
    version: bool,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let opts = parse_args()?;

    if opts.version {
        println!("runway-music {VERSION}");
        return Ok(());
    }
    if opts.help {
        print_usage();
        return Ok(());
    }
    if opts.list {
        return list_default_device();
    }
    if opts.self_test {
        return self_test();
    }

    run_engine(&opts)
}

fn run_engine(opts: &Options) -> Result<(), Box<dyn Error>> {
    let rc = engine::runway_music_start();
    if rc < 0 {
        return Err(format!("failed to start audio engine (code {rc}): {}", last_error()).into());
    }

    let (sample_rate, channels) = engine::stream_info();
    let sink_desc = match &opts.file {
        Some(path) => format!(" | frames -> {}", path.display()),
        None => String::new(),
    };
    eprintln!(
        "runway-music v{VERSION} | loopback {sample_rate} Hz, {channels} ch, {FRAME_LEN}-byte frames{sink_desc}"
    );

    let mut sink = match &opts.file {
        Some(path) => Some(FrameSink::new(path)?),
        None => None,
    };
    let mut sink_failures = 0u32;

    let mut csv = match &opts.csv {
        Some(path) => Some(CsvSink::new(path)?),
        None => None,
    };

    let mut last_status = Instant::now();
    let mut last_frame: Option<RunwayFrame> = None;

    loop {
        let mut frame = RunwayFrame::default();
        // SAFETY: rame is a live local with the ABI layout.
        let polled = unsafe { engine::runway_music_poll(&mut frame) };

        if polled < 0 {
            let message = last_error();
            engine::runway_music_stop();
            return Err(format!("audio engine stopped (code {polled}): {message}").into());
        }

        let mut got_frame = false;
        if polled == 1 {
            got_frame = true;
            last_frame = Some(frame);
            let t_ms = frame_time_ms(&frame, sample_rate);

            let mut disable_csv = false;
            if let Some(sink) = csv.as_mut() {
                if let Err(err) = sink.write(&frame, t_ms) {
                    eprintln!("warning: csv write failed: {err}");
                    disable_csv = true;
                }
            }
            if disable_csv {
                csv = None;
            }

            let mut disable_sink = false;
            if let Some(file_sink) = sink.as_mut() {
                match file_sink.write(&encode_frame(&frame, t_ms)) {
                    Ok(()) => sink_failures = 0,
                    Err(err) => {
                        sink_failures += 1;
                        if sink_failures == 1 {
                            eprintln!("warning: frame file write failed: {err}");
                        }
                        if sink_failures >= 200 {
                            disable_sink = true;
                        }
                    }
                }
            }
            if disable_sink {
                eprintln!("warning: disabling frame file sink after repeated failures");
                sink = None;
            }

            if frame.beat != 0 {
                println!(
                    "[beat] t={t_ms}ms rms={:.3} peak={:.3} strength={:.2}",
                    frame.rms, frame.peak, frame.beat_strength
                );
            }
        }

        if !opts.quiet && got_frame && last_status.elapsed() >= STATUS_INTERVAL {
            if let Some(frame) = last_frame {
                println!(
                    "t={:>8}ms rms {:.2} peak {:.2} |{}|",
                    frame_time_ms(&frame, sample_rate),
                    frame.rms,
                    frame.peak,
                    meter(&frame.bands)
                );
                last_status = Instant::now();
            }
        }

        if polled == 0 {
            std::thread::sleep(POLL_INTERVAL);
        }
    }
}

/// Stream-time milliseconds for a frame. The C frame omits `t_ms`; it can be
/// reconstructed exactly from the analyser frame index and hop size.
fn frame_time_ms(frame: &RunwayFrame, sample_rate: u32) -> u32 {
    if sample_rate == 0 {
        return 0;
    }
    let samples = u64::from(frame.seq.saturating_sub(1)) * HOP as u64;
    (samples * 1_000 / u64::from(sample_rate)) as u32
}

/// The C frame omits `t_ms` and `flux`; fill them for the 68-byte dev file
/// format (`flux` is not available through the ABI and is written as 0).
fn encode_frame(frame: &RunwayFrame, t_ms: u32) -> [u8; FRAME_LEN] {
    BeatFrame {
        seq: frame.seq,
        t_ms,
        beat: frame.beat != 0,
        beat_strength: frame.beat_strength,
        rms: frame.rms,
        peak: frame.peak,
        flux: 0.0,
        bands: frame.bands,
    }
    .encode()
}

/// One horizontal bar character per frequency band.
fn meter(bands: &[f32]) -> String {
    const LEVELS: [char; 10] = [' ', '.', ':', '-', '=', '+', '*', '#', '%', '@'];
    bands
        .iter()
        .map(|v| LEVELS[(v.clamp(0.0, 1.0) * 9.0).round() as usize])
        .collect()
}

fn self_test() -> Result<(), Box<dyn Error>> {
    let started = engine::runway_music_start();
    println!("runway_music_start -> {started}");
    if started < 0 {
        return Err(format!("start failed: {}", last_error()).into());
    }

    let (sample_rate, channels) = engine::stream_info();
    println!("stream: {sample_rate} Hz, {channels} ch");

    let begin = Instant::now();
    let mut polls = 0u32;
    let mut fresh = 0u32;
    let mut beats = 0u32;
    let mut last: Option<RunwayFrame> = None;

    while begin.elapsed() < Duration::from_millis(500) {
        let mut frame = RunwayFrame::default();
        // SAFETY: rame is a live local with the ABI layout.
        let polled = unsafe { engine::runway_music_poll(&mut frame) };
        polls += 1;
        match polled {
            1 => {
                fresh += 1;
                if frame.beat != 0 {
                    beats += 1;
                }
                last = Some(frame);
            }
            code if code < 0 => {
                let message = last_error();
                engine::runway_music_stop();
                return Err(format!("poll -> {code}: {message}").into());
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    engine::runway_music_stop();
    println!("runway_music_stop done");
    println!(
        "self-test: polls={polls} fresh={fresh} beats={beats} source={} last={last:?}",
        engine::runway_music_capture_mode()
    );
    if fresh == 0 {
        return Err("self-test: no frames published by the capture thread".into());
    }
    Ok(())
}

fn last_error() -> String {
    let mut buf = [0u8; 1024];
    // SAFETY: uf is a live local and uf.len() is its capacity.
    let len = unsafe { engine::runway_music_last_error(buf.as_mut_ptr(), buf.len()) };
    if len == 0 {
        return "(no error message)".to_string();
    }
    String::from_utf8_lossy(&buf[..len.min(buf.len())]).into_owned()
}

/// Appends one CSV row per analysed frame for offline comparison.
///
/// `t_ms` is stream time (monotonic from capture start), so a comparison script
/// can find the first audible frame and rebase everything to "song position 0".
struct CsvSink {
    writer: BufWriter<File>,
    pending: u32,
}

impl CsvSink {
    fn new(path: &Path) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let file = File::create(path)?;
        let mut writer = BufWriter::new(file);
        writeln!(
            writer,
            "t_ms,beat,beat_count,strength,rms,peak,b0,b1,b2,b3,b4,b5,b6,b7"
        )?;
        Ok(Self { writer, pending: 0 })
    }

    fn write(&mut self, frame: &RunwayFrame, t_ms: u32) -> std::io::Result<()> {
        writeln!(
            self.writer,
            "{},{},{},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4}",
            t_ms,
            frame.beat,
            frame.beat_count,
            frame.beat_strength,
            frame.rms,
            frame.peak,
            frame.bands[0],
            frame.bands[1],
            frame.bands[2],
            frame.bands[3],
            frame.bands[4],
            frame.bands[5],
            frame.bands[6],
            frame.bands[7]
        )?;
        self.pending += 1;
        if self.pending >= 100 {
            self.pending = 0;
            self.writer.flush()?;
        }
        Ok(())
    }
}

impl Drop for CsvSink {
    fn drop(&mut self) {
        let _ = self.writer.flush();
    }
}

/// Writes the newest frame atomically-ish: `<path>.tmp` then rename over `<path>`.
struct FrameSink {
    path: PathBuf,
    tmp: PathBuf,
}

impl FrameSink {
    fn new(path: &Path) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let mut tmp = path.as_os_str().to_os_string();
        tmp.push(".tmp");
        Ok(Self {
            path: path.to_path_buf(),
            tmp: PathBuf::from(tmp),
        })
    }

    fn write(&self, bytes: &[u8; FRAME_LEN]) -> std::io::Result<()> {
        let mut file = File::create(&self.tmp)?;
        file.write_all(bytes)?;
        file.flush()?;
        drop(file);
        // On Windows this maps to MoveFileEx(MOVEFILE_REPLACE_EXISTING), so it
        // replaces an existing frame file in one step.
        fs::rename(&self.tmp, &self.path)
    }
}

fn parse_args() -> Result<Options, String> {
    let mut opts = Options {
        file: None,
        csv: None,
        quiet: false,
        list: false,
        self_test: false,
        help: false,
        version: false,
    };

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--file" => {
                let path = args
                    .next()
                    .ok_or_else(|| "--file requires a path argument".to_string())?;
                opts.file = Some(PathBuf::from(path));
            }
            "--csv" => {
                let path = args
                    .next()
                    .ok_or_else(|| "--csv requires a path argument".to_string())?;
                opts.csv = Some(PathBuf::from(path));
            }
            "--quiet" | "-q" => opts.quiet = true,
            "--list" => opts.list = true,
            "--self-test" => opts.self_test = true,
            "--help" | "-h" => opts.help = true,
            "--version" | "-V" => opts.version = true,
            other => return Err(format!("unknown argument: {other} (try --help)")),
        }
    }

    Ok(opts)
}

fn print_usage() {
    println!(
        "runway-music {VERSION}
System-audio loopback beat detector (dev harness for the UE4SS engine).

Usage:
  runway-music [--file <path>] [--csv <path>] [--quiet] [--list] [--self-test]

Options:
  --file <path>  Mirror the newest 68-byte frame to <path> (atomic rename).
  --csv <path>   Append one row per analysed frame (t, beat, bands...) for
                 offline comparison against the game's cooked NRT data.
  --quiet, -q    Only print beat lines (level bars suppressed).
  --list         Print the default render device and exit.
  --self-test    Start, poll for ~500 ms, stop, and print the result.
  --help, -h     Show this help.
  --version, -V  Show the version."
    );
}

fn list_default_device() -> Result<(), Box<dyn Error>> {
    wasapi::initialize_mta().ok()?;
    let enumerator = wasapi::DeviceEnumerator::new()?;
    let device = enumerator.get_default_device(wasapi::Direction::Render)?;
    println!("default render device: {}", device.get_friendlyname()?);
    Ok(())
}
