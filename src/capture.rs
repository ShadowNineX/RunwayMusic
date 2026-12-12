//! WASAPI shared-mode **loopback** capture of the default render device.
//!
//! Loopback is not a separate device: we open the default *render* endpoint and
//! then initialise the client in the *capture* direction. In shared mode the
//! `wasapi` crate adds `AUDCLNT_STREAMFLAGS_LOOPBACK` for us, so the stream
//! delivers exactly what the system is currently playing (all applications
//! mixed together).
//!
//! Everything here is safe Rust; the raw COM objects live inside the crate.

use std::collections::VecDeque;
use std::error::Error;

use wasapi::{
    deinitialize, initialize_mta, AudioCaptureClient, AudioClient, DeviceEnumerator, Direction,
    Handle, SampleType, StreamMode, WasapiError, WaveFormat,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Byte layout of one sample in the device mix format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SampleFormat {
    F32,
    I16,
    I32,
}

impl SampleFormat {
    fn width(self) -> usize {
        match self {
            SampleFormat::F32 => 4,
            SampleFormat::I16 => 2,
            SampleFormat::I32 => 4,
        }
    }

    fn from_mix_format(bits: u16) -> Result<Self> {
        match bits {
            16 => Ok(SampleFormat::I16),
            32 => Ok(SampleFormat::I32),
            other => Err(format!("unsupported loopback sample width: {other} bits").into()),
        }
    }
}

/// Where the captured audio comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    /// Everything the default render device plays, including this game.
    Device = 1,
    /// Everything except this process tree (Windows process loopback).
    ExcludeSelf = 2,
}

/// A live loopback capture stream on the default render device.
pub struct LoopbackCapture {
    mode: CaptureMode,
    /// Kept alive for the lifetime of the stream (owns the COM client state).
    client: AudioClient,
    capture: AudioCaptureClient,
    event: Handle,
    sample_rate: u32,
    channels: u16,
    block_align: usize,
    format: SampleFormat,
    /// Raw little-endian PCM frames waiting to be converted.
    queue: VecDeque<u8>,
    /// Reused scratch buffer for one batch of frames.
    bytes: Vec<u8>,
    /// Hard cap so a stalled consumer cannot grow memory without bound.
    max_queued_bytes: usize,
}

impl LoopbackCapture {
    /// Open capture for the configured source.
    ///
    /// By default this is a Windows *process* loopback that excludes this process
    /// tree, so the game's own soundtrack and SFX never feed the analyser. Set
    /// `RUNWAY_MUSIC_EXCLUDE_SELF=0` to capture the device mix instead. If
    /// process loopback is unavailable (Windows 10 before 2004), this falls back
    /// to the device mix automatically.
    ///
    /// The caller owns the COM apartment (see [ComApartment]); this function
    /// does not initialize or deinitialize COM itself.
    pub fn new() -> Result<Self> {
        if env_flag("RUNWAY_MUSIC_EXCLUDE_SELF", true) {
            match Self::new_excluding_self() {
                Ok(capture) => return Ok(capture),
                Err(err) => eprintln!(
                    "[runway-music] process loopback unavailable ({err}); using device loopback"
                ),
            }
        }

        Self::new_device()
    }

    /// Capture everything the default render device plays, including this game.
    fn new_device() -> Result<Self> {
        let enumerator = DeviceEnumerator::new()?;
        let device = enumerator.get_default_device(Direction::Render)?;
        let mut client = device.get_iaudioclient()?;

        let format = client.get_mixformat()?;
        let (def_period, _min_period) = client.get_device_period()?;

        let mode = StreamMode::EventsShared {
            autoconvert: false,
            buffer_duration_hns: def_period,
        };
        // Render device + Capture direction => the crate enables LOOPBACK.
        client.initialize_client(&format, Direction::Capture, mode, None)?;

        let event = client.set_get_eventhandle()?;
        let capture = client.get_audiocaptureclient()?;
        client.start_stream()?;

        Self::finish(client, capture, event, &format, CaptureMode::Device)
    }

    /// Windows process loopback with `include_tree = false`, which the crate maps
    /// to `PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE`: the game's own
    /// output is excluded, every other application is captured.
    fn new_excluding_self() -> Result<Self> {
        let mut client = AudioClient::new_application_loopback_client(std::process::id(), false)?;

        // Process loopback needs an explicit format; the virtual device accepts
        // float32. Autoconvert lets WASAPI resample to this.
        let format = WaveFormat::new(32, 32, SampleType::Float, 48_000, 2, None);
        let mode = StreamMode::EventsShared {
            autoconvert: true,
            buffer_duration_hns: 0,
        };
        client.initialize_client(&format, Direction::Capture, mode, None)?;

        let event = client.set_get_eventhandle()?;
        let capture = client.get_audiocaptureclient()?;
        client.start_stream()?;

        Self::finish(client, capture, event, &format, CaptureMode::ExcludeSelf)
    }

    fn finish(
        client: AudioClient,
        capture: AudioCaptureClient,
        event: Handle,
        format: &WaveFormat,
        mode: CaptureMode,
    ) -> Result<Self> {
        let sample_rate = format.get_samplespersec();
        let channels = format.get_nchannels();
        let block_align = format.get_blockalign() as usize;
        let subformat = format.get_subformat()?;

        let sample_format = match subformat {
            SampleType::Float => {
                if format.get_bitspersample() != 32 {
                    return Err(format!(
                        "unsupported float loopback format: {} bits",
                        format.get_bitspersample()
                    )
                    .into());
                }
                SampleFormat::F32
            }
            SampleType::Int => SampleFormat::from_mix_format(format.get_bitspersample())?,
        };

        if channels == 0 || block_align < channels as usize * sample_format.width() {
            return Err(format!(
                "inconsistent loopback mix format: {channels} ch, {block_align} byte frames"
            )
            .into());
        }

        // Keep at most ~2 seconds of audio buffered.
        let max_queued_bytes = sample_rate as usize * block_align * 2;

        Ok(Self {
            mode,
            client,
            capture,
            event,
            sample_rate,
            channels,
            block_align,
            format: sample_format,
            queue: VecDeque::with_capacity(block_align * 8192),
            bytes: Vec::with_capacity(block_align * 8192),
            max_queued_bytes,
        })
    }

    /// Which source this stream captures.
    pub fn mode(&self) -> CaptureMode {
        self.mode
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Block until data is available or the timeout elapses.
    ///
    /// Returns `false` on timeout. A device error is reported as `true` so that
    /// the following [`read_mono`](Self::read_mono) surfaces it.
    pub fn wait(&self, timeout_ms: u32) -> bool {
        match self.event.wait_for_event(timeout_ms) {
            Ok(()) => true,
            Err(WasapiError::EventTimeout) => false,
            Err(_) => true,
        }
    }

    /// Read all currently available frames, append downmixed mono `f32` to `out`.
    /// Returns the number of frames read.
    pub fn read_mono(&mut self, out: &mut Vec<f32>) -> Result<usize> {
        // Drain every packet the audio engine has ready for us.
        loop {
            if self.queue.len() >= self.max_queued_bytes {
                break;
            }
            let before = self.queue.len();
            self.capture.read_from_device_to_deque(&mut self.queue)?;
            if self.queue.len() == before {
                break;
            }
        }

        self.clamp_queue();

        let frame_len = self.block_align;
        let frames = self.queue.len() / frame_len;
        if frames == 0 {
            return Ok(0);
        }

        self.bytes.clear();
        self.bytes.extend(self.queue.drain(..frames * frame_len));

        downmix(
            self.format,
            self.channels as usize,
            frame_len,
            &self.bytes,
            out,
        );

        Ok(frames)
    }

    /// Drop the oldest whole frames if the producer ran far ahead.
    fn clamp_queue(&mut self) {
        let max = self.max_queued_bytes - (self.max_queued_bytes % self.block_align);
        if self.queue.len() <= max {
            return;
        }
        let excess = self.queue.len() - max;
        let drop = excess.div_ceil(self.block_align) * self.block_align;
        let drop = drop.min(self.queue.len());
        self.queue.drain(..drop);
    }
}

impl Drop for LoopbackCapture {
    fn drop(&mut self) {
        let _ = self.client.stop_stream();
    }
}

/// Convert interleaved PCM frames to mono by averaging channels.
fn downmix(
    format: SampleFormat,
    channels: usize,
    frame_len: usize,
    bytes: &[u8],
    out: &mut Vec<f32>,
) {
    let channels = channels.max(1);
    let width = format.width();

    out.reserve(bytes.len() / frame_len);
    for frame in bytes.chunks_exact(frame_len) {
        let mut sum = 0.0f32;
        for ch in 0..channels {
            let off = ch * width;
            let sample = match format {
                SampleFormat::F32 => {
                    f32::from_le_bytes([frame[off], frame[off + 1], frame[off + 2], frame[off + 3]])
                }
                SampleFormat::I16 => {
                    let v = i16::from_le_bytes([frame[off], frame[off + 1]]);
                    v as f32 / 32_768.0
                }
                SampleFormat::I32 => {
                    let v = i32::from_le_bytes([
                        frame[off],
                        frame[off + 1],
                        frame[off + 2],
                        frame[off + 3],
                    ]);
                    v as f32 / 2_147_483_648.0
                }
            };
            sum += sample;
        }
        out.push((sum / channels as f32).clamp(-1.0, 1.0));
    }
}

/// RAII COM apartment for the capture thread.
///
/// wasapi never initializes COM itself and its deinitialize must run after
/// every WASAPI object created in the apartment has been dropped, so the guard
/// is declared before the capture stream and therefore dropped after it.
pub struct ComApartment {
    active: bool,
}

impl ComApartment {
    /// Initialize a multi-threaded apartment on the current thread.
    pub fn mta() -> Result<Self> {
        let hr = initialize_mta();
        if hr.is_err() {
            return Err(format!("CoInitializeEx(MTA) failed: {hr:?}").into());
        }
        Ok(Self { active: true })
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.active {
            // SAFETY: balances this thread's initialize_mta; all WASAPI objects
            // created in the apartment are dropped before this guard.
            unsafe { deinitialize() };
        }
    }
}

/// Read a boolean environment flag (`0/false/off/no` disable it).
fn env_flag(name: &str, default: bool) -> bool {
    match std::env::var(name) {
        Ok(value) => !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        ),
        Err(_) => default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downmix_f32_stereo() {
        let mut bytes = Vec::new();
        for (l, r) in [(0.5f32, -0.5f32), (1.0, 1.0), (-0.25, 0.25)] {
            bytes.extend_from_slice(&l.to_le_bytes());
            bytes.extend_from_slice(&r.to_le_bytes());
        }
        let mut mono = Vec::new();
        downmix(SampleFormat::F32, 2, 8, &bytes, &mut mono);
        assert_eq!(mono.len(), 3);
        assert!(mono[0].abs() < 1e-6);
        assert!((mono[1] - 1.0).abs() < 1e-6);
        assert!(mono[2].abs() < 1e-6);
    }

    #[test]
    fn downmix_i16_stereo() {
        let mut bytes = Vec::new();
        for (l, r) in [(i16::MAX, i16::MIN), (16_384, 16_384)] {
            bytes.extend_from_slice(&l.to_le_bytes());
            bytes.extend_from_slice(&r.to_le_bytes());
        }
        let mut mono = Vec::new();
        downmix(SampleFormat::I16, 2, 4, &bytes, &mut mono);
        assert_eq!(mono.len(), 2);
        assert!(mono[0].abs() < 1e-4);
        assert!((mono[1] - 0.5).abs() < 1e-3);
    }

    #[test]
    fn downmix_i32_mono() {
        let bytes = i32::MAX.to_le_bytes();
        let mut mono = Vec::new();
        downmix(SampleFormat::I32, 1, 4, &bytes, &mut mono);
        assert_eq!(mono.len(), 1);
        // i32::MAX / 2^31 is just under 1.0.
        assert!((mono[0] - 1.0).abs() < 1e-6);
    }
}
