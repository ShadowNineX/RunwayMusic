#pragma once

// Shared C ABI between the Rust audio engine and the UE4SS C++ bridge.
// Keep this in sync with `src/engine.rs` (RunwayFrame) and `src/ue4ss.rs`.

#include <cstddef>
#include <cstdint>

#ifdef __cplusplus
extern "C" {
#endif

// Mirrors `#[repr(C)] pub struct RunwayFrame` in Rust.
typedef struct RunwayFrame
{
    uint32_t seq;
    uint32_t beat;          // 0 / 1 on this hop
    uint32_t beat_count;    // monotonic; never loses an onset between polls
    float beat_strength;
    float rms;
    float peak;
    float bands[8];
} RunwayFrame;

// Implemented by Rust (src/engine.rs).
int32_t runway_music_start(void);
void runway_music_stop(void);
int32_t runway_music_poll(RunwayFrame* out);
/// Writes UTF-8 bytes (no NUL) into uf, returns bytes written.
size_t runway_music_last_error(uint8_t* buf, size_t cap);
uint32_t runway_music_abi_version(void);
/// 0 unknown, 1 device mix, 2 system audio excluding this game.
uint32_t runway_music_capture_mode(void);

// Implemented by C++ (bridge/main.cpp), called from Rust's start_mod/uninstall_mod.
void* rm_bridge_start(void);
void rm_bridge_uninstall(void* mod);

#ifdef __cplusplus
}
#endif




