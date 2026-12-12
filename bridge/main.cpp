// UE4SS v3.0.1 mod bridge for RunwayMusic.
//
// Owns no audio logic: the Rust half of this DLL captures the Windows system
// audio and publishes a lock-free frame. This file only:
//   1. hooks `effectsController_C:ReceiveTick` so all UObject work happens on the
//      game thread (no dependency on UE4SS's optional AActorTick detour),
//   2. toggles between "system audio" and "in-game music" (F9),
//   3. writes `effectsController_C.beatValue` (the game's own tick copies it into
//      every decor material's `beat` scalar) and zeros the track visualizer bands,
//   4. fires `onSoftBeat` / `onHardBeat` for the dome flash, car pulse and
//      hard-beat materials.
//
// While system audio is active the game's `radio_C` is silenced and its
// onset/loudness gates are pushed out of reach, so only the system mix drives the
// lights. Everything is runtime state; nothing on disk is modified.

#include <Mod/CppUserModBase.hpp>

#include <DynamicOutput/Output.hpp>
#include <Unreal/AActor.hpp>
#include <Unreal/FProperty.hpp>
#include <Unreal/Hooks.hpp>
#include <Unreal/TArray.hpp>
#include <Unreal/UClass.hpp>
#include <Unreal/UFunction.hpp>
#include <Unreal/UFunctionStructs.hpp>
#include <Unreal/UObject.hpp>
#include <Unreal/UObjectGlobals.hpp>
#include <Unreal/UScriptStruct.hpp>
#include <Unreal/Property/FArrayProperty.hpp>
#include <Unreal/Property/FObjectProperty.hpp>
#include <Unreal/Property/FStructProperty.hpp>
#include <Unreal/Property/FNumericProperty.hpp>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdlib>
#include <string>

#include "runway_music_bridge.h"

// Injected by build.rs from CARGO_PKG_VERSION; the fallback keeps standalone
// bridge compiles working.
#ifndef RUNWAY_MUSIC_VERSION
#define RUNWAY_MUSIC_VERSION L"0.0.0-dev"
#endif

using namespace RC;

namespace
{
// Runtime tuning, read once from the environment so the feel can be dialled in
// without rebuilding. `RUNWAY_MUSIC_*` variables are listed in the README.
struct Tuning
{
    float decay_tau = 0.30f;  // seconds; impulse half-life feel (matches the game timeline)
    float hard_ratio = 1.55f; // beat_strength needed for onHardBeat
    float band_gain = 1.0f;   // extra visualizer gain on top of the Rust band gain
    float level_gain = 0.0f;  // continuous floor; 0 = game-like (beatValue only)
    float hard_min_interval_ms = 1000.0f; // guaranteed hard-beat cadence
};

auto tuning() -> const Tuning&
{
    static const Tuning value = [] {
        Tuning out{};
        auto read = [](const char* name, float fallback, float low, float high) {
            const char* raw = std::getenv(name);
            if (!raw || !*raw)
            {
                return fallback;
            }
            const float parsed = std::strtof(raw, nullptr);
            return (parsed >= low && parsed <= high) ? parsed : fallback;
        };
        const float tau_ms = read("RUNWAY_MUSIC_TAU_MS", 300.0f, 40.0f, 2000.0f);
        out.decay_tau = tau_ms / 1000.0f;
        out.hard_ratio = read("RUNWAY_MUSIC_HARD_RATIO", 1.55f, 0.5f, 10.0f);
        out.hard_min_interval_ms = read("RUNWAY_MUSIC_HARD_MIN_MS", 1000.0f, 100.0f, 5000.0f);
        out.band_gain = read("RUNWAY_MUSIC_BAND_GAIN", 1.0f, 0.1f, 6.0f);
        out.level_gain = read("RUNWAY_MUSIC_LEVEL_GAIN", 0.0f, 0.0f, 6.0f);
        return out;
    }();
    return value;
}
constexpr float kMinValue = 1.0f;         // material `beat` default / idle level
constexpr float kMaxValue = 10.0f;        // matches radio_C's `beatValue = 10`
constexpr float kSuppressedThreshold = 1.0e6f;
constexpr uint32_t kStatusLogTicks = 900; // ~15 s at 60 fps
constexpr int kToggleVirtualKey = 0x78;   // VK_F9
constexpr int64_t kAudioRetryMs = 2000;

// Declared locally so this translation unit never pulls <Windows.h>, which would
// define TCHAR as char without UNICODE and break UE4SS's string types.
extern "C" __declspec(dllimport) short __stdcall GetAsyncKeyState(int virtual_key);

// `musicParameters` row fields on radio_C.currentAnalyzerParameters. The suffix
// hashes are part of the cooked property names (UE4 blueprint struct mangling).
constexpr const wchar_t* kGateFloatProps[] = {
    L"onsetStrengthThreshold_8_F331F1F441E00727DE578EA5660A1BA9",
    L"loudnessNormalizedThreshold_10_A7900A414D13E984D8DBB285E48BF65C",
    L"onsetLoudnessThreshold_27_52B112BE48D09461CE1D5B91C6E1D9A6",
    L"softbeatOnsetStrengthThreshold_30_A4BE954D4C7D5C34FCB565A8E4B09B62",
    L"softbeatLoudnessThreshold_32_63BBE8B149748E1357C4A5B88B9B27AC",
};
constexpr const wchar_t* kGateBoolProps[] = {
    L"usesLoudness_1_941D1A9047F74E26A4807C8A8F3750CC",
    L"usesOnset_3_5340E755426C34DB5DDDD88C0D9DF111",
};
constexpr const wchar_t* kReactorClassPath =
    L"/Game/audio/effectsController.effectsController_C";

struct GateSnapshot
{
    bool captured = false;
    float floats[std::size(kGateFloatProps)]{};
    uint8_t bools[std::size(kGateBoolProps)]{};
    float volume_multiplier = 1.0f;
};

struct Globals
{
    // Cross-thread signals.
    std::atomic<uint32_t> pending_toggles{0};
    std::atomic<bool> requested_system_audio{true};
    std::atomic<bool> audio_ok{false};
    std::atomic<bool> shutdown{false};

    // Game-thread state.
    Unreal::UObject* reactor_instance = nullptr;
    Unreal::UObject* radio = nullptr;
    Unreal::UObject* radio_music = nullptr;
    Unreal::UFunction* tick_function = nullptr;
    int32_t tick_hook = -1;
    Unreal::UFunction* radio_function = nullptr;
    int32_t radio_hook = -1;
    GateSnapshot gate{};
    float value = kMinValue;
    int64_t last_tick_ns = 0;
    int64_t last_hard_beat_ns = 0;
    uint32_t last_beat_count = 0;
    bool beat_baseline = false;
    uint32_t status_ticks = 0;
    uint32_t beats_fired = 0;
    uint32_t writes = 0;
    bool schema_logged = false;
    bool announced_system = false;
    RunwayFrame last_frame{};
    bool have_frame = false;
};

Globals g{};

auto log(const wchar_t* message) -> void
{
    Output::send(message);
}

auto log_string(const std::wstring& message) -> void
{
    Output::send(message.c_str());
}

auto audio_error_string() -> std::wstring
{
    wchar_t buffer[512]{};
    const size_t len = runway_music_last_error(
        reinterpret_cast<uint8_t*>(buffer), (sizeof(buffer) / sizeof(wchar_t)) - 1);
    if (len == 0)
    {
        return L"unknown error";
    }
    return std::wstring(buffer, buffer + len / sizeof(wchar_t));
}

// ---------------------------------------------------------------- reflection

auto find_reactor_class() -> Unreal::UClass*
{
    auto* cls = Unreal::UObjectGlobals::StaticFindObject<Unreal::UClass*>(
        nullptr, nullptr, kReactorClassPath);
    if (cls)
    {
        return cls;
    }
    if (auto* instance = Unreal::UObjectGlobals::FindFirstOf(L"effectsController_C"))
    {
        return instance->GetClassPrivate();
    }
    return nullptr;
}

auto radio_music_component(Unreal::UObject* radio) -> Unreal::UObject*
{
    if (g.radio_music)
    {
        return g.radio_music;
    }

    auto* prop = radio->GetPropertyByNameInChain(L"music");
    if (!prop || prop->GetElementSize() != sizeof(void*))
    {
        return nullptr;
    }

    auto* object_prop = static_cast<Unreal::FObjectProperty*>(prop);
    auto* slot = object_prop->ContainerPtrToValuePtr<void>(radio);
    if (!slot)
    {
        return nullptr;
    }

    g.radio_music = object_prop->GetObjectPropertyValue(slot);
    return g.radio_music;
}

auto gate_struct(Unreal::UObject* radio) -> void*
{
    return radio->GetValuePtrByPropertyNameInChain<void>(L"currentAnalyzerParameters");
}

/// Read or write the five gate floats and two gate booleans.
/// `write` false captures into `snapshot`; `write` true applies `floats`/`bools`.
auto access_gates(Unreal::UObject* radio, bool write, GateSnapshot& snapshot) -> bool
{
    auto* struct_ptr = gate_struct(radio);
    auto* struct_prop = radio->GetPropertyByNameInChain(L"currentAnalyzerParameters");
    if (!struct_ptr || !struct_prop || struct_prop->GetElementSize() == 0)
    {
        return false;
    }

    auto* script_struct = static_cast<Unreal::FStructProperty*>(struct_prop)->GetStruct();
    if (!script_struct)
    {
        return false;
    }

    for (size_t index = 0; index < std::size(kGateFloatProps); ++index)
    {
        auto* prop = script_struct->GetPropertyByNameInChain(kGateFloatProps[index]);
        if (!prop || prop->GetElementSize() != sizeof(float))
        {
            return false;
        }
        auto* slot = prop->ContainerPtrToValuePtr<float>(struct_ptr);
        if (!slot)
        {
            return false;
        }
        if (write)
        {
            *slot = snapshot.floats[index];
        }
        else
        {
            snapshot.floats[index] = *slot;
        }
    }

    for (size_t index = 0; index < std::size(kGateBoolProps); ++index)
    {
        auto* prop = script_struct->GetPropertyByNameInChain(kGateBoolProps[index]);
        if (!prop || prop->GetElementSize() != sizeof(uint8_t))
        {
            return false;
        }
        auto* slot = prop->ContainerPtrToValuePtr<uint8_t>(struct_ptr);
        if (!slot)
        {
            return false;
        }
        if (write)
        {
            *slot = snapshot.bools[index];
        }
        else
        {
            snapshot.bools[index] = *slot;
        }
    }

    return true;
}

auto set_music_volume(Unreal::UObject* music, float volume, bool notify) -> void
{
    if (!music)
    {
        return;
    }

    if (auto* slot = music->GetValuePtrByPropertyNameInChain<float>(L"VolumeMultiplier"))
    {
        *slot = volume;
    }

    if (!notify)
    {
        return;
    }

    if (auto* function = music->GetFunctionByNameInChain(L"SetVolumeMultiplier"))
    {
        struct
        {
            float volume_multiplier;
        } params{volume};
        music->ProcessEvent(function, &params);
    }
}

// -------------------------------------------------------------- mode control

auto reset_beat_state() -> void
{
    g.value = kMinValue;
    g.last_tick_ns = 0;
    g.beat_baseline = false;
}

auto resolve_radio() -> bool
{
    if (g.radio)
    {
        return true;
    }
    g.radio = Unreal::UObjectGlobals::FindFirstOf(L"radio_C");
    g.radio_music = nullptr;
    if (!g.radio)
    {
        return false;
    }
    log(STR("[RunwayMusic] radio_C resolved\n"));
    return true;
}

/// Capture the values the mod is about to change, so vanilla can be restored to
/// exactly what the current song had. Always called on an ownership transition,
/// never once per session, so a song change while vanilla is active cannot make
/// the snapshot stale.
auto capture_gate_snapshot() -> void
{
    if (g.gate.captured || !resolve_radio())
    {
        return;
    }

    GateSnapshot snapshot{};
    if (!access_gates(g.radio, false, snapshot))
    {
        log(STR("[RunwayMusic] analyzer gate schema mismatch; suppression disabled\n"));
        return;
    }

    if (auto* music = radio_music_component(g.radio))
    {
        if (auto* volume = music->GetValuePtrByPropertyNameInChain<float>(L"VolumeMultiplier"))
        {
            snapshot.volume_multiplier = *volume;
        }
    }
    snapshot.captured = true;
    g.gate = snapshot;
}

auto apply_suppression() -> void
{
    if (!g.gate.captured || !resolve_radio())
    {
        return;
    }

    GateSnapshot suppressed = g.gate;
    for (float& threshold : suppressed.floats)
    {
        threshold = kSuppressedThreshold;
    }
    for (uint8_t& enabled : suppressed.bools)
    {
        enabled = 0;
    }

    if (!access_gates(g.radio, true, suppressed))
    {
        return;
    }

    set_music_volume(radio_music_component(g.radio), 0.0f, true);
}

auto restore_vanilla(bool notify) -> void
{
    g.announced_system = false;
    if (!g.gate.captured)
    {
        return;
    }

    if (g.radio)
    {
        access_gates(g.radio, true, g.gate);
        set_music_volume(g.radio_music, g.gate.volume_multiplier, notify);
    }
    g.gate = {};
    log(STR("[RunwayMusic] mode: in-game music (vanilla state restored)\n"));
}

/// Feed the system-audio bands into the controller's display array. The game's
/// own tick smooths `targetFrequencyDisplay` into `currentFrequencyDisplay` and
/// from there into the `amplitudeN` material parameters of the track visualizer.
auto write_display_bands(Unreal::UObject* reactor) -> void
{
    if (!reactor || !g.have_frame)
    {
        return;
    }

    for (const wchar_t* name : {L"targetFrequencyDisplay", L"currentFrequencyDisplay"})
    {
        auto* display = reactor->GetValuePtrByPropertyNameInChain<Unreal::TArray<float>>(name);
        if (!display)
        {
            continue;
        }

        const auto count = display->Num();
        auto* data = display->GetData();
        if (count <= 0 || !data)
        {
            continue;
        }

        for (int index = 0; index < count; ++index)
        {
            const float band = g.last_frame.bands[std::min<int>(index, 7)];
            data[index] = std::clamp(band * tuning().band_gain, 0.0f, 1.0f);
        }
    }
}

// ------------------------------------------------------------- game thread

/// Post-tick on radio_C: runs after the soundtrack's own volume fade and its
/// ConstantQ update, so muting and band-zeroing cannot be overwritten that frame.
/// Temporary: dump what the visualizer actually receives.
auto log_visualizer_state(Unreal::UObject* reactor) -> void
{
    if (!reactor)
    {
        return;
    }

    auto sample = [reactor](const wchar_t* name, float* out, int count) {
        auto* array = reactor->GetValuePtrByPropertyNameInChain<Unreal::TArray<float>>(name);
        if (!array)
        {
            return -1;
        }
        const auto total = array->Num();
        auto* data = array->GetData();
        for (int index = 0; index < count; ++index)
        {
            out[index] = (data && index < total) ? data[index] : 0.0f;
        }
        return total;
    };

    float target[4]{};
    float current[4]{};
    const int target_count = sample(L"targetFrequencyDisplay", target, 4);
    const int current_count = sample(L"currentFrequencyDisplay", current, 4);

    auto* mics = reactor->GetValuePtrByPropertyNameInChain<Unreal::TArray<float>>(L"audioVisualizerDynaMat");
    const int mic_count = mics ? mics->Num() : -1;

    Output::send(STR("[RunwayMusic] vis target[{}]={:.3f},{:.3f},{:.3f},{:.3f} current[{}]={:.3f},{:.3f},{:.3f},{:.3f} mids={}\n"),
                 target_count, target[0], target[1], target[2], target[3],
                 current_count, current[0], current[1], current[2], current[3],
                 mic_count);
}
auto on_radio_tick(Unreal::UnrealScriptFunctionCallableContext& context, void*) -> void
{
    auto* radio = context.Context;
    if (!radio || g.shutdown.load(std::memory_order_acquire))
    {
        return;
    }
    if (!(g.requested_system_audio.load(std::memory_order_relaxed) &&
          g.audio_ok.load(std::memory_order_relaxed)))
    {
        return;
    }

    if (g.radio != radio)
    {
        g.radio = radio;
        g.radio_music = nullptr;
    }

    apply_suppression();
    if (g.reactor_instance)
    {
        write_display_bands(g.reactor_instance);
    }
}

auto on_reactor_tick(Unreal::UnrealScriptFunctionCallableContext& context, void*) -> void
{
    auto* reactor = context.Context;
    if (!reactor || g.shutdown.load(std::memory_order_acquire))
    {
        return;
    }

    // F9 edge detection. Done here, on the game thread, because this hook is the
    // only callback we can guarantee is alive; UE4SS's on_update is not.
    static bool toggle_was_down = false;
    const bool toggle_down = (::GetAsyncKeyState(kToggleVirtualKey) & 0x8000) != 0;
    if (toggle_down && !toggle_was_down)
    {
        g.pending_toggles.fetch_add(1, std::memory_order_relaxed);
    }
    toggle_was_down = toggle_down;

    if (g.reactor_instance != reactor)
    {
        g.reactor_instance = reactor;
        // A new instance can mean a new level: drop every cached pointer and
        // the snapshot, which belongs to the previous soundscape.
        g.radio = nullptr;
        g.radio_music = nullptr;
        g.gate = {};
        reset_beat_state();
        log(STR("[RunwayMusic] reactor instance changed; caches reset\n"));
    }

    if (const uint32_t toggles = g.pending_toggles.exchange(0, std::memory_order_acq_rel); toggles > 0)
    {
        if (toggles & 1)
        {
            const bool next = !g.requested_system_audio.load(std::memory_order_relaxed);
            g.requested_system_audio.store(next, std::memory_order_relaxed);
            if (next)
            {
                log(STR("[RunwayMusic] mode: system audio\n"));
            }
            else
            {
                log(STR("[RunwayMusic] mode: in-game music\n"));
            }
        }
        // Any pending toggle invalidates the envelope: a stale impulse must not
        // survive a mode change.
        reset_beat_state();
    }

    const bool want_system = g.requested_system_audio.load(std::memory_order_relaxed);
    const bool audio_ok = g.audio_ok.load(std::memory_order_relaxed);
    const bool system_active = want_system && audio_ok;

    if (!system_active)
    {
        restore_vanilla(true);
        return;
    }

    // Entering or continuing ownership: snapshot once per transition, then keep
    // the mute/gates asserted every tick (cheap float writes) so a song change's
    // FadeIn or a re-read analyzer row cannot leak in-game beats.
    const bool newly_active = !g.announced_system;
    capture_gate_snapshot();
    apply_suppression();
    if (newly_active)
    {
        g.announced_system = true;
        log(STR("[RunwayMusic] mode: system audio (in-game music muted)\n"));
    }

    RunwayFrame frame{};
    const int32_t polled = runway_music_poll(&frame);
    if (polled < 0)
    {
        log(STR("[RunwayMusic] capture stopped; restoring vanilla state\n"));
        log_string(L"[RunwayMusic] capture error: " + audio_error_string() + L"\n");
        g.audio_ok.store(false, std::memory_order_release);
        restore_vanilla(true);
        return;
    }

    using clock = std::chrono::steady_clock;
    const int64_t now_ns =
        std::chrono::duration_cast<std::chrono::nanoseconds>(clock::now().time_since_epoch()).count();
    float delta = g.last_tick_ns > 0
                      ? static_cast<float>(static_cast<double>(now_ns - g.last_tick_ns) / 1.0e9)
                      : 0.016f;
    if (!(delta > 0.0f) || delta > 0.25f)
    {
        delta = 0.016f;
    }
    g.last_tick_ns = now_ns;

    if (polled == 1)
    {
        g.last_frame = frame;
        g.have_frame = true;
    }

    if (!g.beat_baseline)
    {
        // Discard whatever the analyser saw before this ownership period.
        g.last_beat_count = frame.beat_count;
        g.beat_baseline = true;
    }

    bool fire_beat = false;
    if (polled == 1 && frame.beat_count != g.last_beat_count)
    {
        g.last_beat_count = frame.beat_count;
        fire_beat = true;
        ++g.beats_fired;
    }

    // Decay first, then inject the impulse, so the written peak is exactly 10.
    float value = kMinValue + (g.value - kMinValue) * std::exp(-delta / tuning().decay_tau);
    if (fire_beat)
    {
        value = kMaxValue;
    }
    else if (polled == 1 && tuning().level_gain > 0.0f)
    {
        // Optional continuous floor (off by default): the shipped game only
        // writes beatValue on beats, so any floor makes the decor look busier.
        const float loudness = std::max(frame.rms, frame.peak * 0.4f);
        const float level =
            std::clamp(std::pow(loudness, 0.6f) * tuning().level_gain, 0.0f, 1.0f);
        value = std::max(value, kMinValue + (kMaxValue - kMinValue) * level);
    }
    value = std::clamp(value, kMinValue, kMaxValue);
    g.value = value;

    if (auto* beat_value = reactor->GetValuePtrByPropertyNameInChain<float>(L"beatValue"))
    {
        *beat_value = value;
        ++g.writes;
    }
    else if (!g.schema_logged)
    {
        g.schema_logged = true;
        log(STR("[RunwayMusic] effectsController_C.beatValue not found; schema mismatch\n"));
    }

    // Drive the track visualizer from the system mix instead of the muted
    // soundtrack; the radio post-hook re-applies this after the game's own write.
    write_display_bands(reactor);

    {
        static int vis_logs = 0;
        static auto next_vis = std::chrono::steady_clock::now();
        const auto now_vis = std::chrono::steady_clock::now();
        if (vis_logs < 6 && now_vis >= next_vis)
        {
            next_vis = now_vis + std::chrono::seconds(2);
            ++vis_logs;
            log_visualizer_state(reactor);
        }
    }

    if (fire_beat)
    {
        // The game gates soft and hard beats separately: every accepted onset
        // pulses the soft decor, strong onsets also trigger the hard pulse
        // (dome, car, hardBeat materials, flipbooks, eye boss).
        // A cadence floor keeps the hard-only consumers alive when the music
        // has no strong transients for a while.
        bool strong = frame.beat_strength >= tuning().hard_ratio;
        const int64_t since_hard_ms = (now_ns - g.last_hard_beat_ns) / 1'000'000;
        if (g.last_hard_beat_ns == 0 ||
            since_hard_ms >= static_cast<int64_t>(tuning().hard_min_interval_ms))
        {
            strong = true;
        }
        if (strong)
        {
            g.last_hard_beat_ns = now_ns;
        }
        if (auto* soft = reactor->GetFunctionByNameInChain(L"onSoftBeat"))
        {
            reactor->ProcessEvent(soft, nullptr);
        }
        if (strong)
        {
            if (auto* hard = reactor->GetFunctionByNameInChain(L"onHardBeat"))
            {
                reactor->ProcessEvent(hard, nullptr);
            }
        }
    }

    if (++g.status_ticks % kStatusLogTicks == 0)
    {
        Output::send(STR("[RunwayMusic] ticks={} writes={} beats={} value={}\n"),
                     g.status_ticks,
                     g.writes,
                     g.beats_fired,
                     value);
    }
}

auto ensure_tick_hook() -> bool
{
    if (g.tick_hook >= 0)
    {
        return true;
    }

    // Function lookup must run on an instance: `GetFunctionByNameInChain` walks
    // `GetClassPrivate()`, which is UClass itself when called on a class object.
    auto* instance = Unreal::UObjectGlobals::FindFirstOf(L"effectsController_C");
    if (!instance)
    {
        return false;
    }

    auto* function = instance->GetFunctionByNameInChain(L"ReceiveTick");
    if (!function)
    {
        return false;
    }

    const int32_t id = function->RegisterPreHook(&on_reactor_tick, nullptr);
    if (id < 0)
    {
        log(STR("[RunwayMusic] failed to hook effectsController_C:ReceiveTick\n"));
        return false;
    }

    g.tick_function = function;
    g.tick_hook = id;
    log(STR("[RunwayMusic] hooked effectsController_C:ReceiveTick\n"));
    return true;
}

auto release_tick_hook() -> void
{
    if (g.radio_function && g.radio_hook >= 0)
    {
        g.radio_function->UnregisterHook(g.radio_hook);
        g.radio_hook = -1;
        g.radio_function = nullptr;
    }

    if (g.tick_function && g.tick_hook >= 0)
    {
        g.tick_function->UnregisterHook(g.tick_hook);
        g.tick_hook = -1;
        g.tick_function = nullptr;
    }
}

/// Hook the reactor's own ReceiveTick on the instance BeginPlay handed us.
/// The lookup runs on the instance because `GetFunctionByNameInChain` uses
/// `GetClassPrivate()`, which on a UClass pointer is the metaclass.
auto hook_reactor(Unreal::UObject* actor) -> void
{
    if (g.tick_hook >= 0 || !actor)
    {
        return;
    }

    auto* function = actor->GetFunctionByNameInChain(L"ReceiveTick");
    if (!function)
    {
        log(STR("[RunwayMusic] effectsController_C has no ReceiveTick\n"));
        return;
    }

    const int32_t id = function->RegisterPreHook(&on_reactor_tick, nullptr);
    if (id < 0)
    {
        log(STR("[RunwayMusic] RegisterPreHook(ReceiveTick) failed\n"));
        return;
    }

    g.tick_function = function;
    g.tick_hook = id;
    log(STR("[RunwayMusic] hooked effectsController_C:ReceiveTick\n"));
}

/// Game-thread bootstrap: the reactor class only exists after its level loads,
/// so this is the first moment we can find and hook its ReceiveTick.
/// Matching on the class name avoids any dependency on global object lookup.
auto on_actor_begin_play(Unreal::AActor* actor) -> void
{
    if (!actor || g.shutdown.load(std::memory_order_acquire))
    {
        return;
    }

    auto* cls = actor->GetClassPrivate();
    if (!cls)
    {
        return;
    }

    static bool logged_alive = false;
    if (!logged_alive)
    {
        logged_alive = true;
        log(STR("[RunwayMusic] BeginPlay callback alive\n"));
    }

    const std::wstring name = cls->GetName();
    if (name == L"effectsController_C")
    {
        hook_reactor(actor);
    }
    else if (name == L"radio_C" && g.radio_hook < 0)
    {
        if (auto* function = actor->GetFunctionByNameInChain(L"ReceiveTick"))
        {
            const int32_t id = function->RegisterPostHook(&on_radio_tick, nullptr);
            if (id >= 0)
            {
                g.radio_function = function;
                g.radio_hook = id;
                log(STR("[RunwayMusic] hooked radio_C:ReceiveTick\n"));
            }
        }
    }
}

// ---------------------------------------------------------------- lifecycle

class RunwayMusicMod final : public RC::CppUserModBase
{
public:
    RunwayMusicMod()
    {
        ModName = STR("RunwayMusic");
        ModVersion = RUNWAY_MUSIC_VERSION;
        ModDescription = STR("System audio drives Neodash light reactions");
        ModAuthors = STR("RunwayMusic");
    }

    ~RunwayMusicMod() override
    {
        shutdown();
    }

    auto shutdown() -> void
    {
        if (m_shutdown_done)
        {
            return;
        }
        m_shutdown_done = true;

        g.shutdown.store(true, std::memory_order_release);
        release_tick_hook();
        // Uninstall can run off the game thread. Property writes are plain
        // memory stores, so restore the volume/gates here without invoking
        // ProcessEvent; the next game start reloads the real values anyway.
        restore_vanilla(false);
        runway_music_stop();
        Output::send(STR("[RunwayMusic] unloaded\n"));
    }

    auto on_program_start() -> void override
    {
        const int32_t result = runway_music_start();
        g.audio_ok.store(result == 0, std::memory_order_release);
        if (result != 0)
        {
            log(STR("[RunwayMusic] audio capture failed to start; staying on in-game music\n"));
            log_string(L"[RunwayMusic] capture error: " + audio_error_string() + L"\n");
        }
        Output::send(STR("[RunwayMusic] v{} started (capture rc={}, source={})\n"), ModVersion, result,
                     runway_music_capture_mode());
    }

    auto on_unreal_init() -> void override
    {
        // UE4SS installs the BeginPlay detour (HookBeginPlay=1 in this install),
        // so this fires on the game thread for every actor and lets us register
        // the ReceiveTick hook exactly when the reactor class is loaded.
        Unreal::Hook::RegisterBeginPlayPreCallback(&on_actor_begin_play);
        log(STR("[RunwayMusic] begin-play bootstrap registered\n"));
    }

    auto on_update() -> void override
    {
        if (g.shutdown.load(std::memory_order_acquire))
        {
            return;
        }

        // Fallback in case BeginPlay never reaches us (e.g. a mod already loaded
        // before the first level). Also keeps capture recovery alive.
        static bool logged_update = false;
        if (!logged_update)
        {
            logged_update = true;
            log(STR("[RunwayMusic] update loop alive\n"));
        }
        ensure_tick_hook();
        retry_capture_if_needed();
    }

private:
    auto retry_capture_if_needed() -> void
    {
        if (g.audio_ok.load(std::memory_order_relaxed))
        {
            return;
        }

        using clock = std::chrono::steady_clock;
        const int64_t now =
            std::chrono::duration_cast<std::chrono::milliseconds>(clock::now().time_since_epoch())
                .count();
        if (now < m_next_audio_retry_ms)
        {
            return;
        }

        m_next_audio_retry_ms = now + kAudioRetryMs;
        const int32_t result = runway_music_start();
        g.audio_ok.store(result == 0, std::memory_order_release);
        if (result != 0)
        {
            log_string(L"[RunwayMusic] capture retry failed: " + audio_error_string() + L"\n");
        }
        else
        {
            log(STR("[RunwayMusic] capture recovered\n"));
        }
    }

    bool m_shutdown_done = false;
    int64_t m_next_audio_retry_ms = 0;
};

} // namespace

extern "C" auto rm_bridge_start() -> void*
{
    try
    {
        return new RunwayMusicMod();
    }
    catch (...)
    {
        RC::Output::send(STR("[RunwayMusic] failed to construct the mod object\n"));
        return nullptr;
    }
}

extern "C" auto rm_bridge_uninstall(void* mod) -> void
{
    if (!mod)
    {
        return;
    }
    try
    {
        auto* instance = static_cast<RunwayMusicMod*>(mod);
        instance->shutdown();
        delete instance;
    }
    catch (...)
    {
        RC::Output::send(STR("[RunwayMusic] exception during uninstall\n"));
    }
}




















