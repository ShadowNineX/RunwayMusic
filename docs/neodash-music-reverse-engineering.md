# Neodash — how music works and how the game reacts to it

Reverse-engineering notes for a "system-sound → in-game light flash" mod.

Target: `G:\SteamLibrary\steamapps\common\Neodash` (Steam app 1585250)

## 0. What the install looks like

| Fact | Value |
| --- | --- |
| Project name | `Runway` (exe: `Runway-Win64-Shipping.exe`, 75.8 MB) |
| Engine | **UE 4.26** (UE4SS pattern scan: `Found EngineVersion: 4.26`) |
| Pak | `Runway/Content/Paks/Runway-WindowsNoEditor.pak`, 2.49 GB, **not encrypted**, 6842 virtual files (legacy pak, no IoStore) |
| Modding runtime already present | **UE4SS v3.0.1 Beta #0 (d935b5b)** in `Runway/Binaries/Win64` |
| Existing mods | `RunwayMP` (C++ mod + "Rust ABI bridge"), `CustomServer` (Lua), `ConsoleEnablerMod`, `BPModLoaderMod`, `Keybinds`, … |
| Dumps present | `UE4SS_ObjectDump.txt` (17 MB), `Runway-Win64-Shipping.exe.i64` (IDA DB) |
| Public class headers | **https://github.com/ShadowNineX/Runway-CXX-Headers** — UE4SS CXX dump, 482 files, real property offsets, verified against this build |

Everything below was read out of the shipped package files (CUE4Parse + UAssetAPI JSON via the uasset toolkit) plus the UE4SS object dump. No code was executed.

## 1. Music pipeline

### Assets

```
/Game/audio/
├── radio                       (radio_C)              ← music player actor
├── effectsController           (effectsController_C)  ← the "reactor"
├── SCM_master / SCM_Music / SCM_SFX / SCM_UI …        ← USoundMix
├── SC_main / SC_UI / SC_traps …                       ← USoundClass
├── tracks/
│   ├── CUE_music               (USoundCue, SoundNodeWaveParam "musicWave", class SC_music)
│   ├── SC_music                (USoundClass, volume 0.32, parent SC_main)
│   ├── MIX_musicInSettings / MIX_musicDeath
│   ├── monsterCatTracks/*      (16 licensed SoundWaves)
│   └── otherTracks/*           (14 SoundWaves)
└── synesthesia/
    ├── musicParameters         (UserDefinedStruct — the row type)
    ├── musicDataList           (DataTable, row struct = musicParameters)
    ├── trailerMusicDataList    (DataTable)
    └── NRT_loudness_*  NRT_onset_*  NRT_constant_*   ← UAudioSynesthesia analysis results
```

### The song catalog is a DataTable row struct, not a "music file format"

`musicParameters` (UserDefinedStruct) fields:

| Field | Meaning |
| --- | --- |
| `soundWave` | the track (`SoundWave`) |
| `songName`, `artistName` | UI |
| `usesLoudness`, `usesOnset` | which curves the track actually has |
| `onsetInterval` | minimum spacing between beats (0.1–0.5 s) |
| `onsetStrengthThreshold` | onset strength gate (0.07–0.42) |
| `loudnessNormalizedThreshold` | loudness gate (0.91–0.999) |
| `onsetLoudnessThreshold` | loudness gate at the onset sample (0.8–0.93) |
| `softbeatOnsetStrengthThreshold`, `softbeatLoudnessThreshold` | softer gate for soft beats |
| `isOnsetIntervalBLocking` | whether the interval veto applies |
| `isMonstercatRelease` | UI / licensing toggle |
| `cutoffBeforeEnd` | seconds before end where the song is swapped |

Rows in `musicDataList`: `showdown`, `time_spender`, `criminals`, `dust_and_ashes`,
`clutch`, `mercy`, `shiawase`, `conflict`, `outThere`, `life_death`, `5meo`,
`sharkHunter`, `on_fire`, `dystopia_2077`, `neon`, `checkpoint`, `turbo_penguin`,
`sphere`, `drive`, `digital_sunset`, `city8401`, `slipstream`,
`music_to_wear_fingerless_gloves`, `more_more_more`, `hollow_sun`, `neon_underworld`,
`Organic_to_synthetic` …

### The important part: analysis is precomputed, not live

The `NRT_*` assets are `ULoudnessNRT`, `UOnsetNRT`, `UConstantQNRT` artefacts
(`/Script/AudioSynesthesia`) generated **offline in the editor** (`AudioAnalyzerNRT`).
`radio_C` holds three parallel arrays of them (`loudnessAnalyzerList`,
`constantAnalyzerList`, `onsetAnalyzerList`) plus the "current" trio.

At runtime the game never runs an FFT on the music. It samples the precomputed
curves at the song's playhead:

```text
radio_C:playSongAtIndex(index, fade, startTime, customIndex)
  updateMusicAnalyserParameters(index)      // GetDataTableRowFromName(musicDataList, row)
  music.SetWaveParameter('musicWave', row.soundWave)   // CUE_music -> SoundNodeWaveParam
  music.FadeIn(3, 1, startTime, 0)   // or music.Play(startTime)
  // pick the analyzers whose .Sound == row.soundWave
  currentMusicDuration = loudnessAnalyzer.Sound.Duration
```

### How a beat is produced (radio_C)

`radio_C:ReceiveTick` (435 instructions) does, every frame while `music` is playing:

1. **Visualizer** — for each display band: `constantAnalyzer.GetNormalizedChannelConstantQAtTime(currentMusicTime, 0, outBands)` then
   `Array_Set(effectsControllerRef.targetFrequencyDisplay, i, band_i)`
2. **Onset detection** — `onsetAnalyzer.GetNormalizedChannelOnsetsBetweenTimes(t, t+Δ, 0, outTimes, outStrengths)`;
   `MaxOfFloatArray(outStrengths)` → best onset; then
   `loudnessAnalyzer.GetNormalizedLoudnessAtTime(onsetTime, outLoudness)`
3. **Gate** — onset strength vs `onsetStrengthThreshold` / `onsetLoudnessThreshold` (and soft variants), with an
   `onsetInterval` timer (`onsetTimerHandle`, `softOnsetByHandle`)
4. **Fire** — on a beat:

```text
effectsControllerRef.beatValue = 10
effectsControllerRef.onSoftBeat()
effectsControllerRef.onHardBeat()
```

`radio_C:handleOnset(inTime)` (the timer/onset callback) does the same `beatValue = 10`.
`radio_C:beat`, `softBeat`, `beatEnd`, `unlockBeat` are the tick's delegate/event-dispatch
entry points (`beatUp`, `lockBeat` flags gate them).

Playlist logic lives in `generateMusicLists` (fills `defaultMusicList` and
`monstercatFreeMusicList` from the DataTable), `nextMusic`, `previousMusic`,
`fadeOutAndInSong`, `reachFinishLine` (`prematureSongFinish`), `playIntroSong`.

## 2. Reaction pipeline (effectsController_C)

`effectsController_C` is a single level actor (`PersistentLevel.effectsController_2`)
with `ReceiveTick` always on (`bCanEverTick`, `bTickEvenWhenPaused`).

### State it keeps

| Property | Role |
| --- | --- |
| `beatValue` (float) | impulse, ~0–10, written by radio on every beat |
| `smoothBeat` (float) | `FInterpTo(smoothBeat, beatValue, dt, 3)` — smoothed impulse |
| `smoothBeat2`, `smoothBeat2RandomValue` | second smoothed/lagging value (timelines) |
| `currentFrequencyDisplay[]`, `targetFrequencyDisplay[]` | 8 bands by default (`numberOfDisplayFrequencies = 8`, `musicMaxFrequency = 20000`) |
| `decorDynamicMaterials[]` | every placeable/decor MID in the level |
| `usesSmoothBeatDecorList[]`, `usesSmoothBeat2[]`, `usesHardBeatSmootedOut[]`, `usesFlipBook[]`, `skeletalDecorList[]` | actor/MID buckets |
| `domeRef` (`skyEffect_C`), `bossRef` (`eyeBossA_C`), `carReference` (`newCar_C`), `voluFogRef` | special receivers |
| `audioVisualizerDynaMat[]` | track-strip visualizer MIDs |

### The per-frame write (the actual "lights flash")

```text
// effectsController_C:ReceiveTick
for (mid in decorDynamicMaterials)
    mid.SetScalarParameterValue('beat', beatValue)          // <-- every light/decor MID

for (decor in usesSmoothBeatDecorList)
    decor.beat = smoothBeat

// skeletal decor
decor.musicValue = 0.6 * clamp(beatValue / 4 - 1, 0, 10)

// audio-visualizer track strips
for (mid in audioVisualizerDynaMat)
    mid.SetScalarParameterValue('sideBumpGameTime', GetTimeSeconds())
    // and amplitude0..amplitudeN from currentFrequencyDisplay (weighted moving average)
```

### What the two beat events do

`onSoftBeat()` (entry 14556):

```text
targetFlipbBook      = random/derived flipbook target
smoothBeat2          = smoothBeat2Timeline value * 10
for (o in usesSmoothBeat2) o.smoothBeat2Update(smoothBeat2, smoothBeat2RandomValue)
```

`onHardBeat()` (entry 14996):

```text
clear timer
for (o in usesFlipBook)      o.dynaMat[i].SetScalarParameterValue('flipbook', flipBook)
domeRef.triggerBeatEffect()                       // sky / dome flash
bossRef.onHardBeatAnimn()                         // boss eye animation
for (mid in audioVisualizerDynaMat) mid.SetScalarParameterValue('sideBumpGameTime', GetTimeSeconds())
carReference.hardBeat()                           // car body pulse timeline
beatValue = Timeline_0 * 10                       // Timeline_0__UpdateFunc
for (o in usesHardBeatSmootedOut) o.dynaMat[i].SetScalarParameterValue('hardBeat', beatValue * k)
```

`Timeline_0__UpdateFunc` drives `beatValue = timelineValue * 10`; when
`makingCinematic` the tick also decays `beatValue = clamp(beatValue - 40*dt, 1, 10)`.

### Material parameters exposed by the shipped materials

`MAT_beatGlow` / `IMAT_beatGlow` (decor glow):

| Param | Type | Default |
| --- | --- | --- |
| `beat` | scalar | 1 |
| `beatModifiesBandThickness` | scalar | 1 |
| `hueShiftsToGlow` | scalar | 0 |
| `BandPosition` | scalar | 0.1 |
| `glowColor` | vector | white |

`MAT_audioVis` / `IMAT_audioVisualizer` (track strips): `amplitude0..N`,
`numberOfFrequencies`, `offset`, `drawOnlyAroundCar`, `deleterPosition`,
`carLocation` (vector), `drawFullyBehindCar` (static switch).

### Summary of the data flow

```text
musicDataList (row: soundWave + gates)
        │
        ▼
radio_C ── music (AudioComponent, CUE_music, SoundClass SC_music)
   │  playhead
   ├── ConstantQNRT  → targetFrequencyDisplay[]  (visualizer bars)
   ├── OnsetNRT + LoudnessNRT → gate → beat
   └── beat:  effectsController.beatValue = 10
              effectsController.onSoftBeat()
              effectsController.onHardBeat()
                        │
                        ▼
              effectsController_C (tick)
                 ├─ decorDynamicMaterials[i].'beat' = beatValue
                 ├─ decor.beat = smoothBeat
                 ├─ 'hardBeat' on hard-beat decor
                 ├─ skyEffect.triggerBeatEffect(), eyeBossA.onHardBeatAnimn()
                 ├─ newCar.hardBeat()
                 └─ audioVis amplitudeN = blended bands
```

## 3. Hook surface for a custom (system-sound) beat source

Ranked by cost/benefit. All of these are reachable from UE4SS without touching
any package file.

1. **`effectsController_C.beatValue` + `onSoftBeat()` / `onHardBeat()`** — exactly
   what the game does. Smallest possible integration: one float write plus 0–2
   `ProcessEvent` calls per detected beat. Everything downstream (all decor
   materials, dome, boss, car, flipbooks) reacts through the game's own code.
2. **`targetFrequencyDisplay[]`** — drive the track-strip visualizer bars from real
   FFT bands (the array is `TArray<float>`, length `numberOfDisplayFrequencies`).
3. **`smoothBeat` / `smoothBeat2`** — only if you want continuous response instead
   of impulse-based flashes; these are overwritten every tick by the game's own
   interpolation from `beatValue`, so prefer driving `beatValue`.
4. **`decor_C.beat` / `placeableObject_C.smoothBeat2Update`** — per-object overrides,
   useful if you want to scope effects to specific props.
5. **`radio_C`** — hook `ReceiveTick` or `onHardBeat` consumers to duck/replace the
   soundtrack, or to keep the vanilla system working in parallel.

Finding the actor:

```lua
local ec = FindFirstOf("effectsController_C")   -- it is a placed level actor
```

Smoke test (UE4SS Lua, e.g. from the console or your `CustomServer`-style mod):

```lua
local ec = FindFirstOf("effectsController_C")
if ec and ec:IsValid() then
    ec.beatValue = 10.0        -- impulse
    ec:onSoftBeat()            -- soft decoration pulse
    ec:onHardBeat()            -- hard pulse: dome flash, car pulse, hardBeat mats
end
```

If that flashes the level, the whole integration is proven.

## 4. Implementation options

### 4.0 Class layouts / headers do exist

`ShadowNineX/Runway-CXX-Headers` is a **UE4SS `CXXHeaderGenerator` dump** of this exact
game (guards are `UE4SS_SDK_*`, one header per class, no `#include`s), 482 files,
including `effectsController.hpp`, `radio.hpp`, `musicParameters.hpp`, `skyEffect.hpp`,
`decor.hpp`, `newCar.hpp`.

It is **not** a standalone SDK (no `Basic.hpp`/`Offsets.hpp`, no engine function
addresses, no GObjects/GNames/ProcessEvent), but it *does* contain accurate
**property offsets and sizes**:

```cpp
float beatValue;                                          // 0x02E8 (size: 0x4)
TArray<float> targetFrequencyDisplay;                     // 0x0288 (size: 0x10)
TArray<class UMaterialInstanceDynamic*> decorDynamicMaterials; // 0x0318 (size: 0x10)
float smoothBeat;                                         // 0x03E8 (size: 0x4)
class AnewCar_C* carReference;                            // 0x02B0 (size: 0x8)
class AskyEffect_C* domeRef;                              // 0x0448 (size: 0x8)
// class size: 0x478
```

Cross-checked against the local `UE4SS_ObjectDump.txt` from this install — all six
offsets match (`beatValue [o: 2E8]`, `smoothBeat [o: 3E8]`, `targetFrequencyDisplay
[o: 288]`, `decorDynamicMaterials [o: 318]`, `carReference [o: 2B0]`, `domeRef
[o: 448]`). So the dump is current for this build and can be used as ground truth.

### 4.1 A. UE4SS C++ mod + Rust DLL — recommended

This is already proven in this install: `Mods/RunwayMP/dlls/main.dll` logs
`[RunwayMP] Rust ABI bridge loaded`, i.e. a UE4SS C++ mod loading a Rust DLL.

With the headers above, the C++ side is tiny and has no reflection guesswork:

```cpp
#include "effectsController.hpp"

auto* ec = UObjectGlobals::FindFirstOf(STR("effectsController_C"));
if (ec) {
    static_cast<AeffectsController_C*>(ec)->beatValue = 10.0f;
    ec->ProcessEvent(ec->GetFunctionByNameInChain(STR("onHardBeat")), nullptr);
}
```

Split:

* **Rust crate (no UE dependency)**
  * `wasapi`/`windows` crate: shared-mode **loopback** capture of the default render
    device. For "system sound that is not the game", use **process loopback**
    (`AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK`) with the game PID excluded.
  * `rustfft` + spectral-flux onset detection (mirror the game's gates:
    strength threshold, min interval, loudness gate) and 8+ log-spaced bands.
  * Output a fixed-size frame (~60 Hz): `beat`, `beatStrength`, `rms`,
    `bands[N]`, `timestamp`.
  * Transport: shared memory ring buffer + Win32 event (lowest latency), or a
    named pipe if simplicity wins.
* **UE4SS C++ mod (thin bridge)**
  * Resolve `effectsController_C` (cache the UObject; re-resolve after level load).
  * Own the IPC reader thread; on the game thread, write `beatValue` and call
    `ProcessEvent(onSoftBeat/onHardBeat)` through the reflected `UFunction`.
  * Write `targetFrequencyDisplay` for the visualizer.
  * Optional: `RegisterHook` on `effectsController_C:ReceiveTick` so writes land
    immediate before the material upload, or just use `ExecuteInGameThread`.

### 4.2 A0. Pure-Rust DLL without UE4SS (also viable now)

With the offsets, the minimum viable flash needs no `ProcessEvent` at all:

```cpp
// what the game's own tick already does every frame
for (auto* mid : ec->decorDynamicMaterials)
    mid->SetScalarParameterValue("beat", ec->beatValue);
```

so a Rust DLL only has to (1) find the `effectsController_C` instance and (2) write a
`f32` at `base + 0x2E8` each frame. Remaining work you would own:

* GObjects/GNames walk or pattern scan to find the actor and compare `FName`s
  (`UE4SS.log` already shows `GUObjectArray` / `FName::ToString` are discoverable);
* `ProcessEvent` (vtable index 67 on 4.26) **only** if you want the extras:
  dome flash, car pulse, `hardBeat` materials, flipbooks, boss animation;
* your own injection into `Runway-Win64-Shipping.exe` (UE4SS gives this for free).

Verdict: doable if you want zero dependency on UE4SS, but it is ~300–500 LOC of
plumbing that UE4SS already maintains, and it loses `FindFirstOf`, the mod loader and
hot reload. The Rust DSP crate is identical either way, so this choice can be deferred.

### 4.3 Why not the `unreal` crates directly

* They are not "SDKs" — they still need a generated bindings layer for **this** build.
  The UE4SS header dump is that layer, but it is written against UE4SS's runtime types
  (`UObject`, `TArray`, `FName`, `ProcessEvent`), not against a Rust crate.
* Calling a **Blueprint** function like `onHardBeat` needs a `UFunction*` plus a
  parameter frame; UE4SS implements exactly this.
* A Rust `unreal`-style crate would still have to replicate GObjects/GNames scanning
  that UE4SS already performs in this install.


### 4.4 Lua-only prototype first (optional 1-evening step)

UE4SS Lua can already write the float and call the BP events (see smoke test).
The blocker is IPC: UE4SS Lua has no socket and a blocking pipe read would stall
the game thread. So the Lua path is best used only to *validate* the visuals with
a scripted/random beat, then move the transport into the C++ mod.

### 4.5 Can the Rust side use those headers? No — and it does not need to

`Runway-CXX-Headers` is C++/UE4SS-flavoured: `TArray`, `FName`, `UObject`,
virtuals, and UE4SS runtime include paths. Binding it into Rust is a dead end:

* `bindgen` output would be unusable (templates, UE allocators, `TArray<T, Allocator>`).
* BP functions are only **declarations** (`void onHardBeat();` with no body/address),
  so they cannot be called as normal C++ functions anyway — you need
  `UFunction*` + `ProcessEvent`, which is a UE4SS/runtime operation.
* Everything UE-specific (object discovery, name lookup, UFunction frames) lives in
  UE4SS, not in the header text.

So the split is: **headers stay in C++**, Rust only speaks its own ABI.

| Approach | Rust role | Needs | Effort |
| --- | --- | --- | --- |
| **A. UE4SS C++ mod + Rust cdylib (recommended)** | audio capture, FFT, onset, bands → `extern "C"` callbacks or shm | UE4SS headers only | low |
| B. Pure Rust DLL/process | audio **and** memory writes (`*(f32*)(ec + 0x2E8) = 10.0`) | own GObjects scan + injector; ProcessEvent only for dome/car/boss | 300–500 LOC extra |
| C. Bindgen over the headers | – | UE4SS SDK internals | not viable |

If you pick B, the headers are still the thing you consult: transcribe six numbers
(`beatValue 0x2E8`, `smoothBeat 0x3E8`, `targetFrequencyDisplay 0x288`,
`decorDynamicMaterials 0x318`, `carReference 0x2B0`, `domeRef 0x448`) and remember
`TArray` is `{void* data; int32 num; int32 max}` (16 bytes).

### 4.6 What not to do

* Feeding system audio into UE's own mixer (SoundSubmix + `GetMagnitudeForFrequencies`)
  and letting `radio_C` analyse it: the game's analysis is NRT (precomputed), and the
  game mixer never sees another process's audio. The capture has to happen outside UE.
* Editing `musicDataList` / `NRT_*` assets: that changes the shipped soundtrack only,
  not arbitrary system audio.

## 5. Suggested architecture

```text
┌─────────────────────────────┐        ┌──────────────────────────────┐
│ RunwayMusic.Audio (Rust)    │  shm   │ RunwayMusic mod (UE4SS C++)  │
│  WASAPI loopback / process  │ ─────► │  reader thread → game thread │
│  loopback (exclude game PID)│ event  │  ec.beatValue = 10           │
│  FFT → bands, RMS, onset    │        │  ec:onSoftBeat()/onHardBeat()│
│  gate → BeatFrame @60 Hz    │        │  ec.targetFrequencyDisplay[] │
└─────────────────────────────┘        └──────────────────────────────┘
                                                     │
                                                     ▼
                                     effectsController_C tick → all decor
                                     materials 'beat', dome, car, bars
```

Rust crates: `windows` (WASAPI + process loopback), `rustfft`, `ringbuf`,
`serde`/`bincode` for the frame, `tracing` for logs.

Beat detector to mirror the game's feel (from `musicParameters`):

* spectral flux on a 1024–2048 window, hop ≈ 10 ms
* adaptive threshold = median + k·MAD over ~1 s
* minimum interval 100–500 ms (map from `onsetInterval`)
* separate "soft" threshold band → `onSoftBeat()`, hard → `onHardBeat()`
* loudness (RMS in dB, normalised) gate to avoid triggering on quiet passages

Practical caveats:

* If the game's own music is playing you will double-trigger. Either exclude the
  game process from the loopback (process loopback), or set `music.VolumeMultiplier`
  to 0 / stop `radio_C` while the mod is active.
* Latency budget: WASAPI loopback ≈ 10–30 ms + FFT hop ≈ 10 ms + IPC < 1 ms.
  Optionally subtract a constant offset so flashes align with what you hear.
* Re-resolve `effectsController_C` after level transitions (`RegisterBeginPlayPreHook`
  pattern used by `CustomServer`).
* `effectsController` may not exist on menu maps — fall back to no-op.

## 6. Open questions / not yet verified

* Exact `onSoftBeat` vs `onHardBeat` split confirmed from bytecode regions, but the
  per-case entry offsets were mapped by code shape, not by the switch table.
* Whether any decor uses `beat` as a 0..1 range (the glow material default is 1 while
  `beatValue` goes to 10) — visual tuning will tell; `smoothBeat` is the 0..10
  smoothed variant.
* `Timeline_0` / `hardbeat` curve shapes (0..1 over ~0.5 s?) not dumped; affects the
  perceived decay, not the hook.
* No runtime test was performed in this pass; the smoke test in §3 is the first thing
  to run in-game.

## 7. Running the mod (current implementation)

The shipped artifact is a single UE4SS C++ mod DLL: the Rust audio engine
(WASAPI loopback → FFT → onset/bands) and the C++ bridge from §4.1 are linked into
the same `runway_music.dll`. There is no IPC, no frame file and no Lua component;
the bridge pre-hooks `ReceiveTick` on the class and writes `effectsController_C.beatValue` /
invokes `onSoftBeat()` / `onHardBeat()` directly.

Each published frame carries both a per-hop `beat` flag and a monotonic
`beat_count`, so an onset is not lost when the 60 Hz game tick polls a 93.75 Hz
analyser. The shared struct is ABI version 2 (56 bytes); the bridge validates
property sizes before writing and logs `schema mismatch` instead of writing on
a mismatched build.

### Build

```powershell
pwsh -File tools\prepare-ue4ss-headers.ps1   # one-time: UE4SS header dump
pwsh -File tools\build-ue4ss-sdk.ps1         # one-time: pinned v3.0.1 UE4SS.lib
cargo build --release --features ue4ss       # -> target\release\runway_music.dll
```

### Install

```powershell
pwsh -File scripts\pack.ps1 -Install
```

or manually, into `<game>\Runway\Binaries\Win64\Mods`:

* `RunwayMusic\dlls\main.dll` — copy of `target\release\runway_music.dll`
  (UE4SS loads C++ mods from `dlls\main.dll`, so the rename matters)
* `RunwayMusic\enabled.txt` — empty marker file
* `mods.txt` — add the line `RunwayMusic : 1`

`scripts\pack.ps1` without `-Install` only stages these files under
`artifacts\RunwayMusic`; with `-Install` it also copies the DLL, writes
`enabled.txt`, and edits `mods.txt` in place (backing it up once to
`mods.txt.bak`, preserving existing lines and line endings).

The `runway-music-cli.exe` binary (plain `cargo build --release`) is an optional
developer harness for the audio engine; it is not part of the installed mod.

### Switching between system audio and in-game music

`radio_C` and the mod both write `effectsController_C.beatValue`, so only one may
own it. The bridge implements a runtime-only switch (default: system audio,
toggled with F9):

| Mode | Runtime effect |
| --- | --- |
| System audio | `radio_C.music.VolumeMultiplier = 0`; the five gate floats in `currentAnalyzerParameters` (`onsetStrengthThreshold`, `loudnessNormalizedThreshold`, `onsetLoudnessThreshold`, `softbeatOnsetStrengthThreshold`, `softbeatLoudnessThreshold`) are pushed to 1e6 and `usesLoudness` / `usesOnset` are cleared. No onsets survive, so `radio_C` cannot write `beatValue` or fire the beat events. |
| In-game music | Original volume and gate values are restored; the mod stops touching `beatValue`. |

Because `updateMusicAnalyserParameters` re-reads the row on every song change and
`FadeIn` resets the component volume, the suppression is re-asserted roughly every
20 ticks (about three times per second) while system mode is active. Nothing on
disk is modified; leaving system mode restores the captured values.

The toggle is polled in `on_update` with a locally declared `GetAsyncKeyState`
(the bridge deliberately avoids `<Windows.h>`, which would define `TCHAR` as
`char` without `UNICODE` and break UE4SS string types). The key press only
increments an atomic; `apply_mode` and every UObject access run on the game
thread inside the `ReceiveTick` pre-hook.

The gate property names are the cooked `musicParameters` field names, which carry
their blueprint mangling:

```
usesLoudness_1_941D1A9047F74E26A4807C8A8F3750CC
usesOnset_3_5340E755426C34DB5DDDD88C0D9DF111
onsetStrengthThreshold_8_F331F1F441E00727DE578EA5660A1BA9
loudnessNormalizedThreshold_10_A7900A414D13E984D8DBB285E48BF65C
onsetLoudnessThreshold_27_52B112BE48D09461CE1D5B91C6E1D9A6
softbeatOnsetStrengthThreshold_30_A4BE954D4C7D5C34FCB565A8E4B09B62
softbeatLoudnessThreshold_32_63BBE8B149748E1357C4A5B88B9B27AC
```



