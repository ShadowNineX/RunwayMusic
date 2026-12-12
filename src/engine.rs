//! Thread-owning audio engine behind the C ABI.
//!
//! A worker thread owns the WASAPI loopback stream and the analyser. The game
//! thread only ever touches atomics: [`runway_music_poll`] copies the newest
//! published frame out of a seqlock-style slot without blocking.
//!
//! The worker builds the capture on its own thread because COM lives on the
//! thread that initialises it. `runway_music_start` still validates the device
//! synchronously: it blocks until the worker reports that capture setup
//! succeeded, but not until the first audio packet arrives.

use std::sync::atomic::{fence, AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::analysis::{Analyzer, AnalyzerConfig};
use crate::capture::{ComApartment, LoopbackCapture};
use crate::frame::BeatFrame;

/// Version of the C ABI. Bump when the exported data or functions change.
pub const ABI_VERSION: u32 = 2;

/// `runway_music_start` failed to initialise the capture device.
const ERR_START: i32 = -1;
/// The worker thread could not be spawned.
const ERR_THREAD: i32 = -2;
/// The engine is not running (never started, stopped, or stopped on error).
const ERR_NOT_RUNNING: i32 = -10;
/// `runway_music_poll` was called with a null output pointer.
const ERR_NULL: i32 = -11;

/// Size of one published frame in 32-bit words: seq, beat, beat count, strength,
/// rms, peak, and eight band energies.
const WORDS: usize = 14;

/// Frame layout handed to the game. Must stay `#[repr(C)]` and in sync with
/// the bridge's header.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RunwayFrame {
    /// Monotonic analyser frame counter.
    pub seq: u32,
    /// 1 when the onset detector fired on this hop, 0 otherwise.
    pub beat: u32,
    /// Monotonic count of detected beats. Unlike `beat`, this never loses an
    /// event when the consumer polls less often than the analyser publishes.
    pub beat_count: u32,
    /// Beat strength relative to the adaptive threshold (1.0 = borderline).
    pub beat_strength: f32,
    /// Broadband RMS level, 0..1.
    pub rms: f32,
    /// Peak sample level, 0..1.
    pub peak: f32,
    /// Log-spaced band energies, 0..1.
    pub bands: [f32; 8],
}

impl RunwayFrame {
    fn from_beat(frame: &BeatFrame) -> Self {
        Self {
            seq: frame.seq,
            beat: u32::from(frame.beat),
            beat_count: 0,
            beat_strength: frame.beat_strength,
            rms: frame.rms,
            peak: frame.peak,
            bands: frame.bands,
        }
    }
}

/// Seqlock slot: `seq` is even while the payload is stable, odd while the
/// worker is writing it. Zero means "nothing published yet".
struct FrameSlot {
    seq: AtomicU32,
    words: [AtomicU32; WORDS],
}

static SLOT: FrameSlot = FrameSlot {
    seq: AtomicU32::new(0),
    words: [const { AtomicU32::new(0) }; WORDS],
};

/// Seqlock value of the last frame handed to a caller.
static CONSUMED: AtomicU32 = AtomicU32::new(0);
/// Monotonic beat counter, carried in the published frame so no onset is lost
/// when the consumer polls slower than the analyser publishes.
static BEAT_COUNT: AtomicU32 = AtomicU32::new(0);
static RUNNING: AtomicBool = AtomicBool::new(false);
static SAMPLE_RATE: AtomicU32 = AtomicU32::new(0);
static CHANNELS: AtomicU32 = AtomicU32::new(0);
static CAPTURE_MODE: AtomicU32 = AtomicU32::new(0);

static WORKER: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);

fn worker_slot() -> MutexGuard<'static, Option<JoinHandle<()>>> {
    WORKER.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn error_slot() -> MutexGuard<'static, Option<String>> {
    LAST_ERROR
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

fn set_last_error(message: Option<String>) {
    *error_slot() = message;
}

/// Copy a completed analysis frame into the lock-free slot.
fn publish(frame: &BeatFrame) {
    if frame.beat {
        BEAT_COUNT.fetch_add(1, Ordering::Relaxed);
    }

    let frame = RunwayFrame::from_beat(frame);
    let beat_count = BEAT_COUNT.load(Ordering::Relaxed);
    let mut words = [0u32; WORDS];
    words[0] = frame.seq;
    words[1] = frame.beat;
    words[2] = beat_count;
    words[3] = frame.beat_strength.to_bits();
    words[4] = frame.rms.to_bits();
    words[5] = frame.peak.to_bits();
    for (i, band) in frame.bands.iter().enumerate() {
        words[6 + i] = band.to_bits();
    }

    // Odd value means "being written". The release fence keeps the payload
    // stores from becoming visible before the odd marker.
    let even = SLOT.seq.load(Ordering::Relaxed) & !1;
    SLOT.seq.store(even.wrapping_add(1), Ordering::Relaxed);
    fence(Ordering::Release);
    for (slot, value) in SLOT.words.iter().zip(words) {
        slot.store(value, Ordering::Relaxed);
    }
    // Publish: payload writes must be visible before the even marker.
    fence(Ordering::Release);
    SLOT.seq.store(even.wrapping_add(2), Ordering::Relaxed);
}

/// Read a consistent frame plus its slot sequence. Returns `None` if there is
/// no frame yet or the worker wins both read attempts.
fn snapshot() -> Option<(u32, RunwayFrame)> {
    for attempt in 0..2 {
        let before = SLOT.seq.load(Ordering::Relaxed);
        if before == 0 || before & 1 != 0 {
            if attempt == 1 {
                return None;
            }
            continue;
        }

        let mut words = [0u32; WORDS];
        for (dst, src) in words.iter_mut().zip(SLOT.words.iter()) {
            *dst = src.load(Ordering::Relaxed);
        }

        // Acquire fence so the payload reads above cannot be reordered after
        // the validation load below.
        fence(Ordering::Acquire);
        let after = SLOT.seq.load(Ordering::Relaxed);
        if before != after {
            if attempt == 1 {
                return None;
            }
            continue;
        }

        let mut bands = [0.0f32; 8];
        for (band, word) in bands.iter_mut().zip(&words[6..]) {
            *band = f32::from_bits(*word);
        }

        return Some((
            before,
            RunwayFrame {
                seq: words[0],
                beat: words[1],
                beat_count: words[2],
                beat_strength: f32::from_bits(words[3]),
                rms: f32::from_bits(words[4]),
                peak: f32::from_bits(words[5]),
                bands,
            },
        ));
    }
    None
}

fn reset_slot() {
    SLOT.seq.store(0, Ordering::Release);
    CONSUMED.store(0, Ordering::Release);
    BEAT_COUNT.store(0, Ordering::Release);
}

/// Start the loopback engine. Idempotent: returns 0 if it is already running.
///
/// Returns a negative value if the capture device could not be initialised or
/// the worker thread could not be started; use [`runway_music_last_error`] for
/// the message.
#[no_mangle]
pub extern "C" fn runway_music_start() -> i32 {
    let mut worker = worker_slot();

    if RUNNING.load(Ordering::Acquire) {
        return 0;
    }

    // Reap a worker that exited on its own after a runtime error.
    if let Some(handle) = worker.take() {
        let _ = handle.join();
    }

    reset_slot();
    set_last_error(None);

    let (init_tx, init_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    RUNNING.store(true, Ordering::Release);

    let spawn = thread::Builder::new()
        .name("runway-music-capture".to_string())
        .spawn(move || worker_main(init_tx));

    let handle = match spawn {
        Ok(handle) => handle,
        Err(err) => {
            RUNNING.store(false, Ordering::Release);
            set_last_error(Some(format!("failed to spawn capture thread: {err}")));
            return ERR_THREAD;
        }
    };

    match init_rx.recv() {
        Ok(Ok(())) => {
            *worker = Some(handle);
            0
        }
        Ok(Err(message)) => {
            RUNNING.store(false, Ordering::Release);
            let _ = handle.join();
            set_last_error(Some(message));
            ERR_START
        }
        Err(_) => {
            RUNNING.store(false, Ordering::Release);
            let _ = handle.join();
            set_last_error(Some(
                "capture worker exited during initialisation".to_string(),
            ));
            ERR_START
        }
    }
}

/// Stop the engine and join the worker. Idempotent and safe from any thread.
#[no_mangle]
pub extern "C" fn runway_music_stop() {
    let mut worker = worker_slot();
    RUNNING.store(false, Ordering::Release);
    if let Some(handle) = worker.take() {
        let _ = handle.join();
    }
    reset_slot();
}

/// Copy the newest frame into `out`.
///
/// Returns 1 when a frame newer than the previous successful poll was written,
/// 0 when nothing new is available, and a negative value if `out` is null or
/// the engine is not running. Never blocks the calling thread.
///
/// # Safety
///
/// out must be null or point to a writable RunwayFrame for the duration
/// of the call.
#[no_mangle]
pub unsafe extern "C" fn runway_music_poll(out: *mut RunwayFrame) -> i32 {
    if out.is_null() {
        return ERR_NULL;
    }
    if !RUNNING.load(Ordering::Acquire) {
        return ERR_NOT_RUNNING;
    }

    let Some((sequence, frame)) = snapshot() else {
        return 0;
    };

    // Single-winner claim. `fetch_max` keeps the watermark monotonic, so an
    // older concurrent poller can never rewind it and cause a duplicate beat.
    if CONSUMED.fetch_max(sequence, Ordering::AcqRel) >= sequence {
        return 0;
    }

    // SAFETY: checked non-null above; the C ABI fixes the pointee layout.
    out.write(frame);
    1
}

/// Copy the last error message into `buf` without a NUL terminator.
///
/// Returns the number of bytes written (0 when there is no error, `buf` is
/// null, or `cap` is zero). The message is truncated to `cap` bytes.
///
/// # Safety
///
/// uf must be null or point to at least cap writable bytes.
#[no_mangle]
pub unsafe extern "C" fn runway_music_last_error(buf: *mut u8, cap: usize) -> usize {
    if buf.is_null() || cap == 0 {
        return 0;
    }

    let errors = error_slot();
    let Some(message) = errors.as_deref() else {
        return 0;
    };

    let bytes = message.as_bytes();
    let len = bytes.len().min(cap);
    // SAFETY: checked non-null above; cap bytes are writable per the contract.
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, len);
    len
}

/// Which source the engine captures: 0 unknown, 1 device mix, 2 system audio
/// excluding this game's process tree.
#[no_mangle]
pub extern "C" fn runway_music_capture_mode() -> u32 {
    CAPTURE_MODE.load(Ordering::Acquire)
}

/// Version probe, kept for ABI compatibility checks.
#[no_mangle]
pub extern "C" fn runway_music_abi_version() -> u32 {
    ABI_VERSION
}

/// Sample rate and channel count of the active (or most recent) stream.
/// A Rust-only convenience for the dev harness; not part of the C ABI.
pub fn stream_info() -> (u32, u16) {
    (
        SAMPLE_RATE.load(Ordering::Acquire),
        CHANNELS.load(Ordering::Acquire) as u16,
    )
}

fn worker_main(init_tx: Sender<Result<(), String>>) {
    // Declared first so it outlives (and is dropped after) the capture stream.
    let com = match ComApartment::mta() {
        Ok(com) => com,
        Err(err) => {
            let _ = init_tx.send(Err(err.to_string()));
            return;
        }
    };

    let mut capture = match LoopbackCapture::new() {
        Ok(capture) => capture,
        Err(err) => {
            let _ = init_tx.send(Err(err.to_string()));
            drop(com);
            return;
        }
    };

    SAMPLE_RATE.store(capture.sample_rate(), Ordering::Release);
    CHANNELS.store(u32::from(capture.channels()), Ordering::Release);
    CAPTURE_MODE.store(capture.mode() as u32, Ordering::Release);

    let mut analyzer = Analyzer::new(capture.sample_rate(), AnalyzerConfig::from_env());

    // Setup is done; unblock `runway_music_start`.
    if init_tx.send(Ok(())).is_err() {
        return;
    }

    let mut mono: Vec<f32> = Vec::with_capacity(16_384);
    while RUNNING.load(Ordering::Acquire) {
        if !capture.wait(100) {
            // No event within the timeout: idle device or silent system.
            thread::sleep(Duration::from_millis(2));
        }

        mono.clear();
        match capture.read_mono(&mut mono) {
            Ok(_) => {
                for frame in analyzer.push(&mono) {
                    publish(&frame);
                }
            }
            Err(err) => {
                set_last_error(Some(format!("capture read failed: {err}")));
                RUNNING.store(false, Ordering::Release);
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_roundtrip_and_poll_freshness() {
        // These tests share process-wide statics, so everything lives in one
        // test to keep the test harness from running them in parallel.
        reset_slot();

        assert_eq!(std::mem::size_of::<RunwayFrame>(), 4 * 14);
        assert_eq!(std::mem::align_of::<RunwayFrame>(), 4);

        let beat = BeatFrame {
            seq: 42,
            t_ms: 123,
            beat: true,
            beat_strength: 2.5,
            rms: 0.25,
            peak: 0.75,
            flux: 0.5,
            bands: [0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 1.0],
        };
        publish(&beat);
        let (_, frame) = snapshot().expect("published frame");
        assert_eq!(frame.seq, 42);
        assert_eq!(frame.beat, 1);
        assert!((frame.beat_strength - 2.5).abs() < f32::EPSILON);
        assert!((frame.rms - 0.25).abs() < f32::EPSILON);
        assert!((frame.peak - 0.75).abs() < f32::EPSILON);
        assert_eq!(frame.bands[7], 1.0);

        RUNNING.store(true, Ordering::Release);
        let mut out = RunwayFrame::default();
        assert_eq!(unsafe { runway_music_poll(&mut out) }, 1);
        assert_eq!(out.seq, 42);
        assert_eq!(unsafe { runway_music_poll(&mut out) }, 0);
        assert_eq!(unsafe { runway_music_poll(std::ptr::null_mut()) }, ERR_NULL);

        RUNNING.store(false, Ordering::Release);
        assert_eq!(unsafe { runway_music_poll(&mut out) }, ERR_NOT_RUNNING);

        reset_slot();
        assert!(snapshot().is_none());
    }
}
