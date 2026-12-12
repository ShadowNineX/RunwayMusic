// UE4SS v3.0.1 mod bridge for RunwayMusic.
//
// Owns no audio logic: the Rust side of this DLL captures the Windows system
// audio and publishes a small lock-free frame. This file only:
//   1. runs on a game-thread hook (actor tick) so UObject access is legal,
//   2. toggles between "system audio" and "in-game music" (F9),
//   3. writes `effectsController_C.beatValue` (which the game's own tick copies
//      into every decor material's `beat` scalar),
//   4. fires `onSoftBeat` / `onHardBeat` for the dome flash, car pulse and
//      hard-beat materials.
//
// While system audio is active the game's own `radio_C` is silenced and its
// onset/loudness gates are pushed out of reach, so only the system mix drives
// the lights.

#include <Mod/CppUserModBase.hpp>

#include <DynamicOutput/Output.hpp>
#include <Unreal/AActor.hpp>
#include <Unreal/FProperty.hpp>
#include <Unreal/Hooks.hpp>
#include <Unreal/Property/FNumericProperty.hpp>
#include <Unreal/Property/FObjectProperty.hpp>
#include <Unreal/Property/FStructProperty.hpp>
#include <Unreal/UClass.hpp>
#include <Unreal/UFunction.hpp>
#include <Unreal/UObject.hpp>
#include <Unreal/UObjectGlobals.hpp>
#include <Unreal/TArray.hpp>
#include <Unreal/UScriptStruct.hpp>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>

#include "runway_music_bridge.h"

// Injected by build.rs from CARGO_PKG_VERSION; the fallback keeps standalone
// bridge compiles working.
#ifndef RUNWAY_MUSIC_VERSION
#define RUNWAY_MUSIC_VERSION L"0.0.0-dev"
#endif

using namespace RC;

namespace
{
constexpr float kDecayTau = 0.12f;        // seconds; how fast the impulse falls back
constexpr float kMinValue = 1.0f;         // material `beat` default / idle level
constexpr float kMaxValue = 10.0f;        // matches radio_C's `beatValue = 10`
constexpr float kSuppressedThreshold = 1.0e6f;
constexpr uint32_t kStatusLogTicks = 900; // ~15 s at 60 fps
constexpr int kToggleVirtualKey = 0x78;   // VK_F9

// Declared locally so this translation unit never pulls <Windows.h>, which would
// define TCHAR as char without UNICODE and break UE4SS's string types.
extern "C" __declspec(dllimport) short __stdcall GetAsyncKeyState(int virtual_key);

// `musicParameters` row fields on radio_C.currentAnalyzerParameters. The suffix
// hashes are part of the cooked property names (UE4 blueprint struct mangling).
constexpr const wchar_t* kGateFloatProps[] = {
    STR("onsetStrengthThreshold_8_F331F1F441E00727DE578EA5660A1BA9"),
    STR("loudnessNormalizedThreshold_10_A7900A414D13E984D8DBB285E48BF65C"),
    STR("onsetLoudnessThreshold_27_52B112BE48D09461CE1D5B91C6E1D9A6"),
    STR("softbeatOnsetStrengthThreshold_30_A4BE954D4C7D5C34FCB565A8E4B09B62"),
    STR("softbeatLoudnessThreshold_32_63BBE8B149748E1357C4A5B88B9B27AC"),
};
constexpr const wchar_t* kGateBoolProps[] = {
    STR("usesLoudness_1_941D1A9047F74E26A4807C8A8F3750CC"),
    STR("usesOnset_3_5340E755426C34DB5DDDD88C0D9DF111"),
};

struct RadioGateState
{
    bool captured = false;
    float floats[std::size(kGateFloatProps)]{};
    uint8_t bools[std::size(kGateBoolProps)]{};
    float volume_multiplier = 1.0f;
    bool volume_captured = false;
};

struct Globals
{
    std::atomic<Unreal::UClass*> reactor_class{nullptr};
    std::atomic<uint32_t> last_beat_seq{0};
    std::atomic<float> value{kMinValue};
    std::atomic<int64_t> last_tick_ns{0};
    std::atomic<uint32_t> beats{0};
    std::atomic<uint32_t> writes{0};
    std::atomic<uint32_t> ticks{0};
    std::atomic<bool> announced{false};

    // Game thread only.
    Unreal::UObject* reactor_instance = nullptr;
    Unreal::UObject* radio = nullptr;
    Unreal::UObject* radio_music = nullptr;
    RadioGateState gate{};
    bool mode_applied = false;
    uint32_t reapply_counter = 0;
};

Globals g{};

// Written by the input thread, consumed by the game thread.
std::atomic<uint32_t> g_pending_toggles{0};
std::atomic<bool> g_system_mode{true};

auto log(const wchar_t* message) -> void
{
    Output::send(message);
}

auto resolve_reactor_class(Unreal::UObject* actor) -> Unreal::UClass*
{
    auto* class_ptr = g.reactor_class.load(std::memory_order_acquire);
    if (class_ptr)
    {
        return class_ptr;
    }

    auto* found = Unreal::UObjectGlobals::FindFirstOf(STR("effectsController_C"));
    if (!found)
    {
        return nullptr;
    }

    class_ptr = found->GetClassPrivate();
    if (!class_ptr || actor->GetClassPrivate() != class_ptr)
    {
        return nullptr;
    }

    g.reactor_class.store(class_ptr, std::memory_order_release);
    log(STR("[RunwayMusic] reactor resolved (effectsController_C)\n"));
    return class_ptr;
}

auto radio_gate_struct(Unreal::UObject* radio) -> void*
{
    return radio->GetValuePtrByPropertyNameInChain<void>(STR("currentAnalyzerParameters"));
}

auto set_radio_gates(Unreal::UObject* radio, bool suppress) -> void
{
    if (!suppress && !g.gate.captured)
    {
        return;
    }

    auto* struct_ptr = radio_gate_struct(radio);
    auto* struct_prop = radio->GetPropertyByNameInChain(STR("currentAnalyzerParameters"));
    if (!struct_ptr || !struct_prop)
    {
        return;
    }

    auto* script_struct = static_cast<Unreal::FStructProperty*>(struct_prop)->GetStruct();
    if (!script_struct)
    {
        return;
    }

    for (size_t index = 0; index < std::size(kGateFloatProps); ++index)
    {
        auto* prop = static_cast<Unreal::FNumericProperty*>(script_struct->GetPropertyByNameInChain(kGateFloatProps[index]));
        if (!prop)
        {
            continue;
        }
        auto* value = prop->ContainerPtrToValuePtr<float>(struct_ptr);
        if (!value)
        {
            continue;
        }
        if (!suppress)
        {
            *value = g.gate.floats[index];
        }
        else if (!g.gate.captured)
        {
            g.gate.floats[index] = *value;
        }
        if (suppress)
        {
            *value = kSuppressedThreshold;
        }
    }

    for (size_t index = 0; index < std::size(kGateBoolProps); ++index)
    {
        auto* prop = script_struct->GetPropertyByNameInChain(kGateBoolProps[index]);
        if (!prop)
        {
            continue;
        }
        auto* value = prop->ContainerPtrToValuePtr<uint8_t>(struct_ptr);
        if (!value)
        {
            continue;
        }
        if (suppress)
        {
            if (!g.gate.captured)
            {
                g.gate.bools[index] = *value;
            }
            *value = 0;
        }
        else
        {
            *value = g.gate.bools[index];
        }
    }

    if (suppress)
    {
        g.gate.captured = true;
    }
}

auto radio_music_component(Unreal::UObject* radio) -> Unreal::UObject*
{
    if (g.radio_music)
    {
        return g.radio_music;
    }

    auto* prop = radio->GetPropertyByNameInChain(STR("music"));
    if (!prop)
    {
        return nullptr;
    }

    auto* object_prop = static_cast<Unreal::FObjectProperty*>(prop);
    auto* value = object_prop->ContainerPtrToValuePtr<void>(radio);
    if (!value)
    {
        return nullptr;
    }

    g.radio_music = object_prop->GetObjectPropertyValue(value);
    return g.radio_music;
}

auto set_music_volume(Unreal::UObject* music, float volume) -> void
{
    if (!music)
    {
        return;
    }

    if (auto* function = music->GetFunctionByNameInChain(STR("SetVolumeMultiplier")))
    {
        struct
        {
            float volume_multiplier;
        } params{volume};
        music->ProcessEvent(function, &params);
        return;
    }

    if (auto* value = music->GetValuePtrByPropertyNameInChain<float>(STR("VolumeMultiplier")))
    {
        *value = volume;
    }
}

auto restore_radio() -> void
{
    if (!g.radio || !g.mode_applied)
    {
        return;
    }
    set_radio_gates(g.radio, false);
    set_music_volume(g.radio_music, g.gate.volume_multiplier);
    log(STR("[RunwayMusic] in-game music restored\n"));
}

auto apply_mode(bool system_audio, bool announce = true) -> void
{
    if (!g.radio)
    {
        g.radio = Unreal::UObjectGlobals::FindFirstOf(STR("radio_C"));
        g.radio_music = nullptr;
        if (!g.radio)
        {
            return;
        }
        log(STR("[RunwayMusic] radio_C resolved\n"));
    }

    auto* music = radio_music_component(g.radio);
    if (music && !g.gate.volume_captured)
    {
        if (auto* value = music->GetValuePtrByPropertyNameInChain<float>(STR("VolumeMultiplier")))
        {
            g.gate.volume_multiplier = *value;
            g.gate.volume_captured = true;
        }
    }

    if (system_audio)
    {
        set_radio_gates(g.radio, true);
        set_music_volume(music, 0.0f);
        if (announce)
        {
            log(STR("[RunwayMusic] mode: system audio (in-game music muted)\n"));
        }
    }
    else
    {
        set_radio_gates(g.radio, false);
        set_music_volume(music, g.gate.volume_multiplier);
        if (announce)
        {
            log(STR("[RunwayMusic] mode: in-game music\n"));
        }
    }
    g.mode_applied = true;
}

auto on_actor_tick(Unreal::AActor* actor, float delta_seconds) -> void
{
    if (!actor)
    {
        return;
    }

    auto* reactor_class = resolve_reactor_class(actor);
    if (!reactor_class || actor->GetClassPrivate() != reactor_class)
    {
        return;
    }

    // A new reactor actor means a new level: drop every cached pointer before
    // touching it again.
    if (g.reactor_instance != actor)
    {
        g.reactor_instance = actor;
        g.radio = nullptr;
        g.radio_music = nullptr;
        g.gate = {};
        g.mode_applied = false;
        g.reapply_counter = 0;
        log(STR("[RunwayMusic] reactor instance changed; caches reset\n"));
    }

    if (const uint32_t toggles = g_pending_toggles.exchange(0, std::memory_order_acq_rel); toggles > 0)
    {
        const bool next = !g_system_mode.load(std::memory_order_relaxed);
        g_system_mode.store(next, std::memory_order_relaxed);
        g.mode_applied = false;
        apply_mode(next);
    }
    else if (!g.mode_applied)
    {
        apply_mode(g_system_mode.load(std::memory_order_relaxed));
    }

    if (g_system_mode.load(std::memory_order_relaxed))
    {
        // A new song re-reads `currentAnalyzerParameters` from the DataTable and
        // FadeIn resets the component volume, so re-assert the mute/gates a few
        // times per second while system audio owns the lights.
        if (++g.reapply_counter >= 20)
        {
            g.reapply_counter = 0;
            apply_mode(true, false);
        }

        // radio_C keeps writing its ConstantQ bands into the controller every
        // tick even while muted, and the game's tick turns them into the track
        // visualizer's amplitude* material parameters. Zero the target right
        // before the consumer runs so the bars settle instead of dancing to the
        // (silent) in-game soundtrack.
        auto zero_display = [actor](const wchar_t* property_name) {
            if (auto* display = actor->GetValuePtrByPropertyNameInChain<Unreal::TArray<float>>(property_name))
            {
                const auto count = display->Num();
                for (int index = 0; index < count; ++index)
                {
                    display->GetData()[index] = 0.0f;
                }
            }
        };
        zero_display(STR("targetFrequencyDisplay"));
        zero_display(STR("currentFrequencyDisplay"));
    }
    else
    {
        return; // In-game music owns the lights; do not touch beatValue.
    }

    RunwayFrame frame{};
    const int32_t polled = runway_music_poll(&frame);

    using clock = std::chrono::steady_clock;
    const int64_t now_ns = std::chrono::duration_cast<std::chrono::nanoseconds>(clock::now().time_since_epoch()).count();
    const int64_t previous_ns = g.last_tick_ns.exchange(now_ns, std::memory_order_relaxed);
    float delta = previous_ns > 0 ? static_cast<float>(static_cast<double>(now_ns - previous_ns) / 1.0e9) : delta_seconds;
    if (!(delta > 0.0f) || delta > 0.25f)
    {
        delta = delta_seconds > 0.0f ? delta_seconds : 0.016f;
    }

    float value = g.value.load(std::memory_order_relaxed);
    bool fire_beat = false;

    if (polled == 1)
    {
        if (frame.beat != 0)
        {
            const uint32_t previous_seq = g.last_beat_seq.load(std::memory_order_relaxed);
            if (previous_seq != frame.seq)
            {
                g.last_beat_seq.store(frame.seq, std::memory_order_relaxed);
                value = kMaxValue;
                fire_beat = true;
                g.beats.fetch_add(1, std::memory_order_relaxed);
            }
        }

        const float level = std::clamp(std::max(frame.rms, frame.peak * 0.5f), 0.0f, 1.0f);
        const float loudness_floor = kMinValue + (kMaxValue - kMinValue) * level;
        value = std::max(value, loudness_floor);
    }

    value = kMinValue + (value - kMinValue) * std::exp(-delta / kDecayTau);
    value = std::clamp(value, kMinValue, kMaxValue);
    g.value.store(value, std::memory_order_relaxed);

    if (auto* beat_value = actor->GetValuePtrByPropertyNameInChain<float>(STR("beatValue")))
    {
        *beat_value = value;
        g.writes.fetch_add(1, std::memory_order_relaxed);
    }
    else if (!g.announced.exchange(true))
    {
        log(STR("[RunwayMusic] effectsController_C.beatValue was not found; schema mismatch\n"));
    }

    if (fire_beat)
    {
        if (auto* soft = actor->GetFunctionByNameInChain(STR("onSoftBeat")))
        {
            actor->ProcessEvent(soft, nullptr);
        }
        if (auto* hard = actor->GetFunctionByNameInChain(STR("onHardBeat")))
        {
            actor->ProcessEvent(hard, nullptr);
        }
    }

    if (g.ticks.fetch_add(1, std::memory_order_relaxed) % kStatusLogTicks == 0)
    {
        Output::send(STR("[RunwayMusic] ticks={} writes={} beats={} value={}\n"),
                     g.ticks.load(std::memory_order_relaxed),
                     g.writes.load(std::memory_order_relaxed),
                     g.beats.load(std::memory_order_relaxed),
                     value);
    }
}
} // namespace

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
        restore_radio();
        runway_music_stop();
    }

    auto on_program_start() -> void override
    {
        const int32_t result = runway_music_start();
        Output::send(STR("[RunwayMusic] v{} audio engine start rc={} abi={}\n"), ModVersion, result, runway_music_abi_version());
    }

    auto on_unreal_init() -> void override
    {
        Unreal::Hook::RegisterAActorTickPreCallback(&on_actor_tick);
        Output::send(STR("[RunwayMusic] hooks ready; press F9 to switch system/in-game audio\n"));
    }

    auto on_update() -> void override
    {
        // Edge-detected hotkey. on_update runs on the UE4SS update thread every
        // frame, so only an atomic crosses over to the game thread.
        const bool down = (::GetAsyncKeyState(kToggleVirtualKey) & 0x8000) != 0;
        if (down && !m_toggle_was_down)
        {
            g_pending_toggles.fetch_add(1, std::memory_order_relaxed);
        }
        m_toggle_was_down = down;
    }

private:
    bool m_toggle_was_down = false;
};

extern "C" auto rm_bridge_start() -> void*
{
    return new RunwayMusicMod();
}

extern "C" auto rm_bridge_uninstall(void* mod) -> void
{
    delete static_cast<RunwayMusicMod*>(mod);
}









