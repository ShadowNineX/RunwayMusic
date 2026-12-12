//! One analysis frame, plus its fixed-size wire encoding.
//!
//! The encoding is deliberately dumb (little-endian, fixed layout) so the game
//! side can parse it from Lua or C++ without a schema library.

/// Number of frequency bands reported per frame.
pub const NUM_BANDS: usize = 8;

/// Bytes per encoded frame.
pub const FRAME_LEN: usize = 4 * 5 + 4 * 4 + 4 * NUM_BANDS;

const MAGIC: u32 = 0x4d_57_52_4e; // "NRWM" little-endian

/// Audio-derived state for one hop (~10 ms).
#[derive(Clone, Copy, Debug, Default)]
pub struct BeatFrame {
    /// Monotonic frame counter.
    pub seq: u32,
    /// Milliseconds since capture start.
    pub t_ms: u32,
    /// True when the onset detector fired on this hop.
    pub beat: bool,
    /// Strength of the beat relative to the adaptive threshold (1.0 = borderline).
    pub beat_strength: f32,
    /// Broadband level, 0..1.
    pub rms: f32,
    /// Peak sample in the hop, 0..1.
    pub peak: f32,
    /// Raw spectral-flux value that drives the detector.
    pub flux: f32,
    /// Log-spaced band energies, 0..1.
    pub bands: [f32; NUM_BANDS],
}

impl BeatFrame {
    /// Fixed-size little-endian encoding.
    ///
    /// ```text
    /// u32 magic | u32 seq | u32 t_ms | u32 beat | f32 strength
    /// f32 rms   | f32 peak | f32 flux | f32 bands[8] | u32 flags
    /// ```
    ///
    /// `flags` is reserved for future use and is always zero today; it pads the
    /// frame to the agreed 68-byte length.
    pub fn encode(&self) -> [u8; FRAME_LEN] {
        fn put_u32(out: &mut [u8], w: &mut usize, v: u32) {
            out[*w..*w + 4].copy_from_slice(&v.to_le_bytes());
            *w += 4;
        }
        fn put_f32(out: &mut [u8], w: &mut usize, v: f32) {
            out[*w..*w + 4].copy_from_slice(&v.to_le_bytes());
            *w += 4;
        }

        let mut out = [0u8; FRAME_LEN];
        let mut w = 0;

        put_u32(&mut out, &mut w, MAGIC);
        put_u32(&mut out, &mut w, self.seq);
        put_u32(&mut out, &mut w, self.t_ms);
        put_u32(&mut out, &mut w, u32::from(self.beat));
        put_f32(&mut out, &mut w, self.beat_strength);
        put_f32(&mut out, &mut w, self.rms);
        put_f32(&mut out, &mut w, self.peak);
        put_f32(&mut out, &mut w, self.flux);
        for b in self.bands {
            put_f32(&mut out, &mut w, b);
        }
        put_u32(&mut out, &mut w, 0); // flags (reserved)

        debug_assert_eq!(w, FRAME_LEN);
        out
    }

    /// Human-readable one-liner used by the CLI.
    pub fn summary(&self) -> String {
        format!(
            "rms={:.3} peak={:.3} flux={:.4} beat={} strength={:.2}",
            self.rms, self.peak, self.flux, self.beat, self.beat_strength
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_roundtrip_layout() {
        let frame = BeatFrame {
            seq: 7,
            t_ms: 1234,
            beat: true,
            beat_strength: 2.5,
            rms: 0.5,
            peak: 0.9,
            flux: 0.125,
            bands: [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8],
        };
        let bytes = frame.encode();
        assert_eq!(bytes.len(), FRAME_LEN);
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), MAGIC);
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 7);
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 1234);
        assert_eq!(u32::from_le_bytes(bytes[12..16].try_into().unwrap()), 1);
        assert!((f32::from_le_bytes(bytes[16..20].try_into().unwrap()) - 2.5).abs() < f32::EPSILON);
    }
}
