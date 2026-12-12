# runway-music

A native UE4SS C++ mod for Neodash that reacts to **system audio**. The DLL contains
a Rust audio engine (WASAPI loopback capture, FFT, spectral-flux onset detection)
and a small C++ bridge that runs on the game thread, writes
`effectsController_C.beatValue`, and fires `onSoftBeat()` / `onHardBeat()`. Every
decor light, the dome and the car react to whatever is playing on your machine —
other apps, a browser, a media player — in real time. No game files are modified.

There is no separate process and no inter-process transport: the audio engine
runs inside the mod DLL and the bridge reads its latest frame directly.

## Architecture

```text
┌──────────────────────────────────────────────────────────┐
│ RunwayMusic.dll  (UE4SS C++ mod, Mods\RunwayMusic)       │
│                                                          │
│  Rust: WASAPI loopback (game excluded) → FFT → bands     │
│        └─ lock-free latest frame (beat, strength, rms,   │
│            peak, 8 bands)                                │
│                     │                                    │
│  C++ bridge: ReceiveTick pre-hook on effectsController_C   │
│        ├─ write beatValue (decays each game tick)        │
│        └─ invoke onSoftBeat() / onHardBeat()             │
└───────────────────────────┬──────────────────────────────┘
                            │ game thread, inside ReceiveTick
                            ▼
              effectsController_C  (game tick)
                decor materials 'beat' scalar, dome flash,
                car pulse, hardBeat materials, visualizer bars
```

The audio engine starts when UE4SS loads the mod and stops on uninstall. The
bridge resolves the reactor lazily and retries until the level has spawned it.

## Building

Requirements: Rust (stable, `x86_64-pc-windows-msvc`), the MSVC C++ toolchain, and
the pinned UE4SS v3.0.1 SDK. First-time SDK setup (header dump + `UE4SS.lib`):

```powershell
pwsh -File tools\prepare-ue4ss-headers.ps1
pwsh -File tools\build-ue4ss-sdk.ps1
```

Build the mod DLL:

```powershell
cargo build --release --features ue4ss
# -> target\release\runway_music.dll
```

Without `--features ue4ss` no C++ bridge is linked, so the DLL has no
`start_mod` entry point; that build is only useful for the developer harness
`runway-music-cli.exe` (see below).

## Installing

Automated (builds, stages `artifacts\RunwayMusic`, copies into the game, enables it):

```powershell
pwsh -File scripts\pack.ps1 -Install
```

Manual:

1. Copy `target\release\runway_music.dll` to
   `<Neodash>\Runway\Binaries\Win64\Mods\RunwayMusic\dlls\main.dll`
   (UE4SS loads C++ mods from `dlls\main.dll`; the file name matters).
2. Create an empty file `<Neodash>\Runway\Binaries\Win64\Mods\RunwayMusic\enabled.txt`.
3. Add `RunwayMusic : 1` to `<Neodash>\Runway\Binaries\Win64\Mods\mods.txt`.
4. Launch Neodash. No separate program needs to run.

`scripts\pack.ps1` without `-Install` only builds and stages
`artifacts\RunwayMusic` (`dlls\main.dll`, `enabled.txt`, `INSTALL.txt`). With
`-Install` it also backs up `mods.txt` to `mods.txt.bak` once and edits it in
place, preserving existing lines and line endings.

## Checking that it works

* `UE4SS.log` in `Runway\Binaries\Win64\` shows
  `[RunwayMusic] v<version> started (capture rc=0)`, then `hooked effectsController_C:ReceiveTick`,
  then `reactor resolved (effectsController_C)` once the level is up. A schema
  problem instead logs `effectsController_C.beatValue was not found`.
* `Mods\mods.txt` contains `RunwayMusic : 1`, and `Mods\RunwayMusic\` contains
  `dlls\main.dll` and `enabled.txt`.
* In game, decor lights pulse with the music; the dome flashes and the car pulses.
* The bridge logs a status line roughly every 15 seconds (beat/write counters).

Optional sanity check of the audio engine without the game:

```powershell
cargo build --release
.\target\release\runway-music-cli.exe --list      # default render device
.\target\release\runway-music-cli.exe --self-test # capture + detector smoke test
.\target\release\runway-music-cli.exe             # print beats and level bars
```

The harness has no game coupling; it only validates the capture/detector half.

## Two modes: system audio or in-game music

The mod owns `effectsController_C.beatValue`, so only one audio source may drive
the lights. Press **F9** at any time to switch:

| Mode | What happens |
| --- | --- |
| **System audio** (default) | WASAPI loopback drives the lights. `radio_C`'s music is muted and its onset/loudness gates are pushed out of reach, so the in-game soundtrack cannot fire beats. |
| **In-game music** | The mod stops touching `beatValue`; `radio_C` and its precomputed curves behave exactly like vanilla, and the music volume/gates are restored. |

The choice is re-asserted a few times per second while system mode is active,
because every new song re-reads its thresholds from `musicDataTable` and `FadeIn`
resets the component volume. The mute/disable is purely runtime state: no asset,
DataTable or save file is modified, and switching back restores the original
volume and thresholds.

Both modes are announced in `UE4SS.log`:

```
[RunwayMusic] mode: system audio (in-game music muted)
[RunwayMusic] mode: in-game music
```

## Troubleshooting

| Symptom | Likely cause | Fix |
| --- | --- | --- |
| Mod not loaded | Wrong `mods.txt` line, wrong folder layout, or missing `enabled.txt` | `RunwayMusic : 1` in `Mods\mods.txt`; DLL at `Mods\RunwayMusic\dlls\main.dll`; empty `Mods\RunwayMusic\enabled.txt`; check `UE4SS.log` |
| No beats | Loopback follows the default output device; nothing playing, or muted | Play audio through the default render device; check the Windows volume mixer; `runway-music --list` shows the device in use |
| Lights constant / never decay | The game's own music is also writing `beatValue` | Press F9 to switch to **system audio** mode, which mutes in-game music and disables its beat gates |
| Actor never found | Level not loaded yet, or on a menu map | Wait until gameplay loads; the bridge retries and logs `reactor resolved` |
| DLL fails to load / mismatch | Not x64, or built against a different UE4SS SDK than the game's v3.0.1 | Rebuild with `--features ue4ss` for `x86_64-pc-windows-msvc` using the pinned SDK in `SDK\RE-UE4SS` |

## Development

```powershell
pwsh -File tools\bootstrap-sdk.ps1   # once per machine: pinned RE-UE4SS + headers + UE4SS.lib
pwsh -File scripts\verify.ps1        # fmt + clippy + tests + release + native mod build
```

`verify.ps1` is the same gate CI runs; add `-SkipNative` when you only touched Rust.
`.github/workflows/ci.yml` has two jobs on `windows-latest`: a fast `rust` job
(format, clippy with `-D warnings`, tests, release build) and a `native` job that
bootstraps the SDK, builds `--features ue4ss`, asserts the `start_mod` /
`uninstall_mod` exports, and uploads `artifacts/RunwayMusic` as a workflow artifact.

`SDK/`, `build/`, `target/` and `artifacts/` are generated and ignored by git;
`tools/bootstrap-sdk.ps1` recreates the first two from the pinned public commits.

## Releasing

Releases are tag-driven; there is no manual upload step.

```powershell
pwsh -File scripts\release.ps1 -Version 0.3.0
```

That bumps `Cargo.toml` (and refreshes `Cargo.lock`), runs `scripts\verify.ps1`,
commits `RunwayMusic 0.3.0`, creates the annotated tag `v0.3.0`, and pushes branch + tag.
The `release` workflow then:

1. rejects the tag unless it is `vX.Y.Z` **and** equals `Cargo.toml`'s version,
2. bootstraps the SDK and runs the full gate (`scripts\verify.ps1`),
3. builds the mod, stages `artifacts\RunwayMusic`, and zips it as
   `RunwayMusic-vX.Y.Z.zip` with a `.sha256` alongside,
4. publishes a GitHub Release with generated notes and those two assets.

Prefer doing it by hand? Bump the version, commit, then:

```powershell
git tag v0.3.0
git push origin main --tags
```

The mod's runtime version comes from `CARGO_PKG_VERSION` (injected into the C++
bridge by `build.rs`), so the tag, the crate version and `[RunwayMusic] v…` in
`UE4SS.log` cannot drift apart. Re-running `release.ps1` with the same version is
refused; use `-NoPush` to stop before touching the remote, or `-SkipVerify` only
when CI will run immediately afterwards.

## Known limitations

These are deliberate trade-offs after an external code review; none blocks normal play:

- **UE4SS lifetime.** The hook is a UE4SS `UFunction` pre-hook and is unregistered on
  uninstall, but UE4SS owns the DLL lifecycle. Uninstalling or hot-reloading while the
  game is running remains a UE4SS-level operation.
- **Rebuilt game schemas.** The bridge validates property sizes before writing and
  logs `schema mismatch` instead of guessing, but the cooked field names
  (`beatValue`, the five gate floats, `usesLoudness`/`usesOnset`) are specific to this
  build. A game patch that renames or retypes them stops the visual reaction until the
  bridge is updated.
- **Capture loss and mute.** The mod only silences in-game music after capture is
  confirmed running, restores vanilla on any capture error, and retries every ~2 s.
  If a capture dies silently (device removed) the game may keep the last asserted mute
  for one tick until the poll reports the failure.
- **Soundtrack events already queued.** `radio_C` schedules beat callbacks from precomputed
  onsets; suppression blocks new ones, but an event queued microseconds before the switch
  can still fire once.

## Tuning

The detector and the reaction feel can be adjusted without rebuilding. Set the
variables for the game process (with Steam: `setx NAME value`, then fully restart
Steam so the game inherits them) and relaunch:

| Variable | Default | Range | Effect |
| --- | --- | --- | --- |
| `RUNWAY_MUSIC_FEEL` | `musical` | musical/game | `game` approximates the shipped per-song gates (~1 pulse/s); `musical` follows the beat grid |
| `RUNWAY_MUSIC_EXCLUDE_SELF` | `1` | 0/1 | Capture system audio **excluding this game** (process loopback). `0` captures the device mix, game audio included |
| `RUNWAY_MUSIC_MIN_INTERVAL_MS` | `340` | 20-1000 | Minimum spacing between beats (the game uses 100-500 ms per song) |
| `RUNWAY_MUSIC_SIGMA` | `2.0` | 0.5-5 | Adaptive threshold multiplier; lower = more beats |
| `RUNWAY_MUSIC_FLUX_FLOOR` | `0.020` | 0.0005-0.2 | Absolute onset floor; lower = quieter hits count |
| `RUNWAY_MUSIC_RMS_FLOOR` | `0.005` | 0.0002-0.2 | Loudness gate; lower = reacts to quiet passages |
| `RUNWAY_MUSIC_HISTORY` | `43` | 8-200 | Hops of flux history behind the adaptive threshold |
| `RUNWAY_MUSIC_TAU_MS` | `300` | 40-2000 | `beatValue` decay time; higher = slower glow falloff |
| `RUNWAY_MUSIC_HARD_RATIO` | `1.55` | 0.5-10 | Beat strength needed for `onHardBeat` (dome/car/boss/hardBeat mats); lower = more hard pulses |
| `RUNWAY_MUSIC_HARD_MIN_MS` | `1000` | 100-5000 | Guarantees a hard beat at least this often while music is playing |
| `RUNWAY_MUSIC_BAND_GAIN` | `1.0` | 0.1-6 | Extra visualizer gain on top of the Rust band gain |
| `RUNWAY_MUSIC_CQT_START_HZ` | `40` | 10-2000 | First Constant-Q band centre (`StartingFrequency`) |
| `RUNWAY_MUSIC_CQT_BANDS` | `48` | 8-96 | Total Constant-Q bands (`NumBands` clamp in the shipped settings) |
| `RUNWAY_MUSIC_CQT_PER_OCTAVE` | `12` | 1-24 | Bands per octave (`NumBandsPerOctave`) |
| `RUNWAY_MUSIC_LEVEL_GAIN` | `0` | 0-6 | Continuous brightness floor; `0` matches the game (lights move only on beats) |

Defaults approximate the shipped `musicParameters` rows: ~160 ms minimum onset
interval, a threshold well above the local mean, one pulse per beat with a
timeline-like 350 ms decay, and a hard/soft split so the dome, car and eye boss
only fire on stronger hits. If the decor still looks busier than in-game music,
raise `RUNWAY_MUSIC_SIGMA`, `RUNWAY_MUSIC_MIN_INTERVAL_MS` and
`RUNWAY_MUSIC_HARD_RATIO`; to make it busier, lower them.
## Analyzer mapping

The Rust analyser mirrors the shipped `UAudioSynesthesia` NRT settings where they
are observable in the cooked assets:

| Game (`NRT_*` assets) | Value | Rust side |
| --- | --- | --- |
| ConstantQ / Loudness `AnalysisPeriod` | 10 ms (measured from the cooked NRT data: 30,153 frames over 301.61 s) | FFT window 2048, hop 256 (~5.3 ms at 48 kHz) |
| `OnsetNRT.GranularityInSeconds` | `0.005` | hop of 256 samples |
| `LoudnessNRT.MaximumFrequency` | `8000` Hz | loudness is computed from the 20–8000 Hz bins |
| `LoudnessNRT` noise floor / curve | −60 dB, curve C | loudness normalised from dBFS over a −60 dB floor (curve C approximated) |
| `bDownmixToMono` | `true` (ConstantQ + Onset) | capture is downmixed to mono before the FFT |
| Display bands | 8 (`numberOfDisplayFrequencies`), sampled at `i * (bands-1)/7`, value `/2` | 8 display slots computed from the same Constant-Q centres, same gain |

`radio_C` selects its eight visualizer values as
`target[i] = ConstantQ[i * ((NumBands - 1) / 7)] / 2`, so the Rust side derives the
same eight centres from a Constant-Q geometry (`RUNWAY_MUSIC_CQT_START_HZ`,
`RUNWAY_MUSIC_CQT_BANDS`, `RUNWAY_MUSIC_CQT_PER_OCTAVE`) and applies the same `/2`
gain. The exact `NumBands` is an engine default that is not serialised in the
cooked asset, so the geometry is env-tunable and defaults to the measured 48 bands at 40 Hz / 12 per octave (fitted by correlating the cooked NRT spectrum with the decoded OGG).
## Comparing against the game

The harness can log every analysed frame, so a capture can be checked against the
game's own analysis for the same song:

```powershell
# 1. start the capture, then press play on the song from 0:00 after the prompt
pwsh -File scripts\capture-song.ps1 -Name showdown -Seconds 120

# 2. score it against the game's gated beats and band curves for that track
pwsh -File scripts\compare-capture.ps1 `
  -Capture captures\showdown.csv `
  -Reference data\reference\showdown_beats.csv `
  -BandReference data\reference\showdown_bands.csv
```

`capture-song.ps1` records `t_ms, beat, beat_count, strength, rms, peak, bands0..7`
per frame; `compare-capture.ps1` finds song position 0 from the leading silence,
allows for output latency, and prints precision/recall/F1 plus the detected BPM.
`data\reference\showdown_beats.csv` is the game's soft-gate beat train for
`F.O.O.L - Showdown`, produced by replaying its `musicParameters` thresholds over
the cooked `NRT_constant_showdown` data.

The band correlation is the parity signal: the eight display bands should track to
~0.85 mean on real playback. Beat precision against the game reference is lower by
design, because the reference is the game's *gated* subset (roughly one pulse per
second on Showdown) while the detector fires on its own cadence/phase. `RUNWAY_MUSIC_FEEL=game`
shifts the detector toward the game's cadence if you prefer that look.
## Where the game logic lives

The reverse-engineering notes — assets, `radio_C` beat pipeline,
`effectsController_C` state, material parameters and the hook surface — are in
[`docs/neodash-music-reverse-engineering.md`](docs/neodash-music-reverse-engineering.md).

















