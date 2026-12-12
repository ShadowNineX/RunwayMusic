# RunwayMusic

A UE4SS mod for **Neodash** that makes the game react to **your system audio** —
Spotify, a browser, a media player — instead of only the built-in soundtrack.

One DLL, no separate app. It captures Windows system audio (excluding the game
itself), runs a beat/spectrum analyser, and drives the game's own reaction
inputs: `effectsController_C.beatValue`, `onSoftBeat()` / `onHardBeat()`, and
the track visualizer's eight frequency bands. Decor lights, the eye boss, the
dome, the car pulse and the visualizer bars all follow what you are listening to.

## Install (players)

You need Neodash with **UE4SS v3.0.1** installed, on Windows 10 2004 or newer.
If there is no `UE4SS.dll` next to `Runway-Win64-Shipping.exe`, install UE4SS
first: [RE-UE4SS v3.0.1](https://github.com/UE4SS-RE/RE-UE4SS/releases/tag/v3.0.1).
Other UE4SS versions may work, but v3.0.1 is what the mod is built and tested
against.

1. Download **`RunwayMusic-vX.Y.Z.zip`** from the
   [Releases](https://github.com/ShadowNineX/RunwayMusic/releases) page.
2. Open the game's mods folder:
   ```
   <Neodash>\Runway\Binaries\Win64\Mods\
   ```
   (that is the folder that also contains `Runway-Win64-Shipping.exe`).
3. Extract the zip there. The zip already contains a `RunwayMusic` folder, so
   after extracting you should see:
   ```
   Mods\RunwayMusic\dlls\main.dll
   Mods\RunwayMusic\enabled.txt
   Mods\RunwayMusic\INSTALL.txt
   ```
   Do not extract into `Mods\RunwayMusic\` — that nests the folder one level too
   deep and the mod will not load.
4. Check that `Mods\mods.txt` contains this line (add it if it is missing; leave
   the other lines alone):
   ```
   RunwayMusic : 1
   ```
5. Launch Neodash, then start music in another app (Spotify, a browser, a media
   player).

`UE4SS.log` (next to the game exe) should show:

```
[RunwayMusic] v0.3.9 started (capture rc=0, source=2)
[RunwayMusic] hooked effectsController_C:ReceiveTick
[RunwayMusic] mode: system audio (in-game music muted)
```

`source=2` means system audio is captured **with the game excluded**, so the
game's own music/SFX never feed back into the analyser. `source=1` means the
fallback device mix was used (older Windows) and the game is included.

To uninstall, delete `Mods\RunwayMusic` and remove the `RunwayMusic : 1` line
from `Mods\mods.txt`.

## Using it

- **F9** switches between *system audio* and *in-game music*. In system mode the
  in-game soundtrack is muted and its beat detection is disabled; switching back
  restores both.
- The mod is enabled by default in system-audio mode.
- Turn the in-game music volume down or mute it if you do not want the two
  soundtracks mixed while you test.

## Install (from source / development)

Requirements: Rust stable (`x86_64-pc-windows-msvc`), MSVC C++ tools, and the
pinned UE4SS v3.0.1 SDK.

```powershell
pwsh -File tools\bootstrap-sdk.ps1          # once: RE-UE4SS + headers + UE4SS.lib
cargo build --release --features ue4ss      # -> target\release\runway_music.dll
pwsh -File scripts\pack.ps1 -Install        # copy + enable in mods.txt
```

Without `--features ue4ss` no C++ bridge is linked and the DLL has no
`start_mod`; that build only produces the developer harness
`runway-music-cli.exe`.

`tools\bootstrap-sdk.ps1` clones the pinned RE-UE4SS tree, which includes the
**private** `Re-UE4SS/UEPseudo` submodule. If your git setup cannot read it,
export a token first: `$env:UE4SS_GIT_TOKEN = 'ghp_...'` (any classic PAT with
`repo` scope).

`scripts\verify.ps1` runs the same gate as CI: format, clippy, tests, release
build, native build, export check.

## Architecture

```text
 system audio (other apps)                      game process
        |                                            |
        | WASAPI process loopback                    |
        | (PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET)     |
        v                                            v
 +----------------------------+          +------------------------------+
 | Rust engine (in the DLL)   |          | C++ bridge (UE4SS mod)       |
 |  FFT 1024 / hop 256        |  frame   |  ReceiveTick pre-hook on     |
 |  48-band ConstantQ mapping |--------->|  effectsController_C         |
 |  spectral-flux onsets      | lock-free|  writes beatValue            |
 |  20 Hz - 8 kHz loudness    |          |  calls onSoftBeat/onHardBeat |
 +----------------------------+          |  feeds targetFrequencyDisplay|
                                         +--------------+---------------+
                                                        |
                                                        v
                                      effectsController_C tick
                                      decor 'beat', hardBeat materials,
                                      dome flash, eye boss, car pulse,
                                      visualizer amplitudes
```

## Tuning

Set environment variables for the game process (with Steam: `setx NAME value`,
then fully restart Steam so the game inherits them):

| Variable | Default | Range | Effect |
| --- | --- | --- | --- |
| `RUNWAY_MUSIC_FEEL` | `musical` | musical/game | `game` approximates the shipped per-song gates (~1 pulse/s); `musical` follows the beat grid |
| `RUNWAY_MUSIC_EXCLUDE_SELF` | `1` | 0/1 | Capture system audio excluding this game. `0` includes the game mix |
| `RUNWAY_MUSIC_MIN_INTERVAL_MS` | `340` | 20-1000 | Minimum spacing between beats |
| `RUNWAY_MUSIC_SIGMA` | `2.0` | 0.5-5 | Adaptive threshold multiplier; lower = more beats |
| `RUNWAY_MUSIC_FLUX_FLOOR` | `0.020` | 0.0005-0.2 | Absolute onset floor |
| `RUNWAY_MUSIC_RMS_FLOOR` | `0.005` | 0.0002-0.2 | Loudness gate |
| `RUNWAY_MUSIC_LOUDNESS_GATE` | `0.80` | 0-1 | Normalised loudness a beat needs (song rows use 0.8-0.97) |
| `RUNWAY_MUSIC_HISTORY` | `43` | 8-200 | Hops behind the adaptive threshold |
| `RUNWAY_MUSIC_TAU_MS` | `300` | 40-2000 | `beatValue` decay time |
| `RUNWAY_MUSIC_HARD_RATIO` | `1.55` | 0.5-10 | Beat strength needed for `onHardBeat` |
| `RUNWAY_MUSIC_HARD_MIN_MS` | `1000` | 100-5000 | Guaranteed hard-beat cadence |
| `RUNWAY_MUSIC_CQT_START_HZ` | `40` | 10-2000 | First ConstantQ band centre |
| `RUNWAY_MUSIC_CQT_BANDS` | `48` | 8-96 | Total ConstantQ bands (measured from the game data) |
| `RUNWAY_MUSIC_CQT_PER_OCTAVE` | `12` | 1-24 | Bands per octave |
| `RUNWAY_MUSIC_BAND_GAIN` | `1.0` | 0.1-6 | Extra visualizer gain |

## Comparing against the game

The analyser mirrors the shipped `UAudioSynesthesia` settings and the exact
`radio_C` display mapping. These measured facts back that up:

- ConstantQ: **48 bands**, 10 ms analysis period, −90 dB floor, 40 Hz start,
  12 bands/octave (fitted against the cooked data).
- Display: `stride = (48 - 1) / 7 = 6`, indices `i * stride`, each value divided
  by 2.
- Loudness: 20–8000 Hz, adaptive normalisation against the loudest content.
- Onset: 5 ms granularity, spectral flux over the music band.

Capture a song and score it against the game's own curves:

```powershell
pwsh -File scripts\capture-song.ps1 -Name showdown -Seconds 120
pwsh -File scripts\compare-capture.ps1 `
  -Capture captures\showdown.csv `
  -Reference data\reference\showdown_beats.csv `
  -BandReference data\reference\showdown_bands.csv
```

Expected band correlation on a real playback is ~0.85-0.89 mean. Beat precision
against the reference is lower by design: the reference is the game's *gated*
subset (~1 pulse/s on Showdown) while the detector fires on its own cadence.

## Troubleshooting

| Symptom | Fix |
| --- | --- |
| Mod not listed | `RunwayMusic : 1` in `Mods\mods.txt`, DLL at `Mods\RunwayMusic\dlls\main.dll`, `enabled.txt` present |
| `capture rc` is negative | Another app holds the audio device; check `runway-music-cli.exe --self-test` |
| No reaction to music | Make sure the music plays on the **default** output device and is not muted |
| Lights flash constantly | `RUNWAY_MUSIC_LOUDNESS_GATE=0.9`, `RUNWAY_MUSIC_SIGMA=2.2`, or `RUNWAY_MUSIC_FEEL=game` |
| Too few pulses | `RUNWAY_MUSIC_MIN_INTERVAL_MS=220`, `RUNWAY_MUSIC_LOUDNESS_GATE=0.7` |
| `source=1` in the log | Process loopback unavailable (Windows < 2004); the device mix is used and includes the game |

## Known limitations

- UE4SS owns the DLL lifecycle; uninstalling/hot-reloading while the game runs is
  a UE4SS-level operation.
- The cooked field names used by the bridge are specific to this game build; a
  patch that renames them logs `schema mismatch` and stops reacting.
- The game's own beat rate differs per song; `RUNWAY_MUSIC_FEEL=game` matches its
  sparser cadence, `musical` follows the beat grid.

## Releases

Releases are built and published from a development machine. GitHub Actions
cannot build the mod: UE4SS's `UEPseudo` submodule is a private repository, so
hosted runners cannot clone it.

```powershell
pwsh -File scripts\publish.ps1 -Version 0.4.0
```

That command:

1. bumps `Cargo.toml`, runs `scripts\verify.ps1`, commits and tags `v0.4.0`,
2. builds the DLL and stages `artifacts\RunwayMusic`,
3. installs it into the local game (unless `-NoDeploy`),
4. writes `RunwayMusic-v0.4.0.zip` plus a `.sha256` file,
5. pushes `main` and the tag, then creates the GitHub Release with both assets
   (`gh release create`). Re-running for an existing tag replaces its assets.

Use `-DryRun` to print the plan without changing anything, and `-NotesFile` to
publish custom release notes.

CI (`.github/workflows/ci.yml`) still runs formatting, clippy, tests and a
non-native release build on every push and pull request.

## Where the game logic lives

Reverse-engineering notes — assets, `radio_C` beat pipeline, `effectsController_C`
state, material parameters, hook surface and the measured NRT settings — are in
[`docs/neodash-music-reverse-engineering.md`](docs/neodash-music-reverse-engineering.md).


