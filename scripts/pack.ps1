#!/usr/bin/env pwsh
<#
.SYNOPSIS
    Build the RunwayMusic UE4SS mod and assemble the installable bundle.

.DESCRIPTION
    Builds the release DLL with the UE4SS C++ bridge linked in
    (cargo build --release --features ue4ss), stages
    artifacts\RunwayMusic (dlls\main.dll + enabled.txt + INSTALL.txt), and with
    -Install copies the mod into the game and enables it in Mods\mods.txt.

    Safe to re-run: the staging folder is rebuilt from scratch, mods.txt is only
    backed up once (mods.txt.bak) before being edited in place, and an existing
    enabled.txt is left alone.

.PARAMETER Install
    Also install into the game: Mods\RunwayMusic\dlls\main.dll, an empty
    Mods\RunwayMusic\enabled.txt, and "RunwayMusic : 1" in Mods\mods.txt.
    Writes into the game folder; without this switch nothing outside the repo
    is touched.

.PARAMETER GamePath
    Neodash install root (the folder containing Runway\Binaries\Win64).
    Defaults to the Steam library path used during development.

.EXAMPLE
    pwsh -File scripts\pack.ps1
    # build + bundle only

.EXAMPLE
    pwsh -File scripts\pack.ps1 -Install
    # build + bundle + copy into the game and enable in mods.txt
#>
[CmdletBinding()]
param(
    [switch]$Install,

    [string]$GamePath = 'G:\SteamLibrary\steamapps\common\Neodash'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# --- Paths ---------------------------------------------------------------
$RepoRoot     = Split-Path -Parent $PSScriptRoot
$DllPath      = Join-Path $RepoRoot 'target\release\runway_music.dll'
$ArtifactRoot = Join-Path $RepoRoot 'artifacts'
$BundleDir    = Join-Path $ArtifactRoot 'RunwayMusic'
$BundleDlls   = Join-Path $BundleDir 'dlls'

# Pinned UE4SS v3.0.1 SDK, produced by tools\build-ue4ss-sdk.ps1.
$SdkLib       = Join-Path $RepoRoot 'build\ue4ss-v3.0.1\Output\Game__Shipping__Win64\bin\UE4SS.lib'
$SdkHeaders   = Join-Path $RepoRoot 'build\ue4ss-headers'

$GameBinaries = Join-Path $GamePath 'Runway\Binaries\Win64'
$GameMods     = Join-Path $GameBinaries 'Mods'
$GameMod      = Join-Path $GameMods 'RunwayMusic'
$ModsTxt      = Join-Path $GameMods 'mods.txt'
$ModsTxtBak   = "$ModsTxt.bak"
$ModName      = 'RunwayMusic'

function Write-Step {
    param([string]$Text)
    Write-Host "==> $Text" -ForegroundColor Cyan
}

function Assert-Directory {
    param([string]$Path, [string]$Message)
    if (-not (Test-Path -LiteralPath $Path -PathType Container)) {
        throw "$Message`n    missing: $Path"
    }
}

# --- 0. Validate inputs before touching anything -------------------------
Write-Step 'Checking inputs'

if (-not (Test-Path -LiteralPath $SdkLib -PathType Leaf)) {
    throw "UE4SS v3.0.1 SDK is not built (missing '$SdkLib').`n    Run: pwsh -File tools\build-ue4ss-sdk.ps1"
}
if (-not (Test-Path -LiteralPath $SdkHeaders -PathType Container)) {
    throw "UE4SS headers are not prepared (missing '$SdkHeaders').`n    Run: pwsh -File tools\prepare-ue4ss-headers.ps1"
}

if ($Install) {
    Assert-Directory -Path $GamePath     -Message 'Game path does not exist (pass -GamePath <Neodash root>).'
    Assert-Directory -Path $GameBinaries -Message 'Game binaries folder does not exist; is this a Neodash install?'
    Assert-Directory -Path $GameMods     -Message 'UE4SS Mods folder does not exist; is UE4SS installed in this game?'
    if (-not (Test-Path -LiteralPath $ModsTxt -PathType Leaf)) {
        throw "mods.txt not found at '$ModsTxt'; UE4SS expects it there. Refusing to guess."
    }
}

# --- 1. Build ------------------------------------------------------------
Write-Step 'Building release DLL (cargo build --release --features ue4ss)'

Push-Location -LiteralPath $RepoRoot
try {
    & cargo build --release --features ue4ss
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release --features ue4ss failed with exit code $LASTEXITCODE."
    }
}
finally {
    Pop-Location
}

if (-not (Test-Path -LiteralPath $DllPath -PathType Leaf)) {
    throw "Build reported success but '$DllPath' is missing."
}

# --- 2. Stage the bundle -------------------------------------------------
Write-Step "Staging bundle in $BundleDir"

# Only ever delete our own staging output, and only directly under artifacts\.
if (Test-Path -LiteralPath $BundleDir) {
    $resolvedBundle = (Resolve-Path -LiteralPath $BundleDir).Path
    $resolvedRoot   = (Resolve-Path -LiteralPath $ArtifactRoot).Path
    if (-not $resolvedBundle.StartsWith($resolvedRoot + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing to remove '$resolvedBundle': it is not inside '$resolvedRoot'."
    }
    Remove-Item -LiteralPath $BundleDir -Recurse -Force
}

New-Item -ItemType Directory -Path $BundleDlls -Force | Out-Null
# UE4SS loads C++ mods from <mod>\dlls\main.dll; the crate output is runway_music.dll.
Copy-Item -LiteralPath $DllPath -Destination (Join-Path $BundleDlls 'main.dll')
Set-Content -LiteralPath (Join-Path $BundleDir 'enabled.txt') -Value '' -Encoding utf8NoBOM -NoNewline

$installTxt = @'
RunwayMusic - system audio -> Neodash lights
============================================

This folder is a UE4SS C++ mod. The DLL contains the Rust audio engine
(WASAPI loopback -> FFT -> onset detection) and a small C++ bridge that
writes effectsController_C.beatValue and calls onSoftBeat()/onHardBeat().

Layout:

  dlls\main.dll   the mod (x64, built against UE4SS v3.0.1)
  enabled.txt     empty marker file that enables the mod

Install:

1. Copy this folder to:

       <Neodash>\Runway\Binaries\Win64\Mods\RunwayMusic

   so that you end up with
   Mods\RunwayMusic\dlls\main.dll and Mods\RunwayMusic\enabled.txt.
   Do not copy it to Mods\RunwayMusic\RunwayMusic - that nests the folder one
   level too deep and the mod will not load.

2. Add this line to <Neodash>\Runway\Binaries\Win64\Mods\mods.txt
   (or use scripts\pack.ps1 -Install, which does steps 1-2):

       RunwayMusic : 1

3. Launch the game. The mod starts its own audio capture thread; no separate
   process is required.

Note: in system-audio mode the mod mutes the in-game soundtrack and disables its
beat detection, so the game's own music cannot double-trigger the lights. Press
F9 to switch back to the vanilla music.

See README.md for troubleshooting.
'@

Set-Content -LiteralPath (Join-Path $BundleDir 'INSTALL.txt') -Value $installTxt -Encoding utf8NoBOM

$bundleFiles = Get-ChildItem -LiteralPath $BundleDir -Recurse -File
Write-Host ("    {0} file(s), {1:N1} KiB" -f $bundleFiles.Count, (($bundleFiles | Measure-Object -Property Length -Sum).Sum / 1KB))

# --- 3. Optional install -------------------------------------------------
$modsTxtAction = $null

if ($Install) {
    Write-Step "Installing mod into $GameMod"

    New-Item -ItemType Directory -Path (Join-Path $GameMod 'dlls') -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $BundleDlls 'main.dll') -Destination (Join-Path $GameMod 'dlls\main.dll') -Force

    $gameEnabled = Join-Path $GameMod 'enabled.txt'
    if (-not (Test-Path -LiteralPath $gameEnabled)) {
        Set-Content -LiteralPath $gameEnabled -Value '' -Encoding utf8NoBOM -NoNewline
    }

    Write-Step "Enabling '$ModName : 1' in $ModsTxt"

    if (-not (Test-Path -LiteralPath $ModsTxtBak)) {
        Copy-Item -LiteralPath $ModsTxt -Destination $ModsTxtBak
        Write-Host "    backed up mods.txt -> mods.txt.bak"
    }

    $bytes     = [IO.File]::ReadAllBytes($ModsTxt)
    $hadBom    = $bytes.Length -ge 3 -and $bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF
    $original  = [IO.File]::ReadAllText($ModsTxt)   # strips BOM if present
    $newline   = if ($original.Contains("`r`n")) { "`r`n" } elseif ($original.Contains("`n")) { "`n" } else { "`r`n" }
    $entry     = "$ModName : 1"

    # Match "Name : anything" on its own line without consuming the line ending.
    $pattern   = "(?m)^[ \t]*$([regex]::Escape($ModName))[ \t]*:[^\r\n]*"
    $hits      = [regex]::Matches($original, $pattern, [Text.RegularExpressions.RegexOptions]::IgnoreCase)

    if ($hits.Count -gt 0) {
        $updated = [regex]::Replace($original, $pattern, $entry, [Text.RegularExpressions.RegexOptions]::IgnoreCase)
        $modsTxtAction = if ($hits.Count -eq 1 -and $hits[0].Value -eq $entry) { 'unchanged' } else { "updated ($($hits.Count) line(s))" }
    }
    else {
        $updated = $original
        if ($updated.Length -gt 0 -and -not $updated.EndsWith("`n")) {
            $updated += $newline
        }
        $updated += $entry + $newline
        $modsTxtAction = 'added'
    }

    if ($updated -ne $original) {
        [IO.File]::WriteAllText($ModsTxt, $updated, [Text.UTF8Encoding]::new($hadBom))
    }

    Write-Host "    mods.txt: $modsTxtAction"
}

# --- 4. Summary ----------------------------------------------------------
Write-Step 'Done'

Write-Host "    built:   $DllPath"
Write-Host "    bundle:  $BundleDir"
Write-Host "             dlls\main.dll"
Write-Host "             enabled.txt"
Write-Host "             INSTALL.txt"

if ($Install) {
    Write-Host "    game:    $GameMod\dlls\main.dll (mod copied)"
    Write-Host "             $GameMod\enabled.txt"
    Write-Host "             $ModsTxt ($modsTxtAction; backup: $(if (Test-Path -LiteralPath $ModsTxtBak) { 'mods.txt.bak' } else { 'none' }))"
    Write-Host ''
    Write-Host '    Launch Neodash; no separate process is needed.' -ForegroundColor Green
}
else {
    Write-Host ''
    Write-Host '    No -Install: game folder untouched.' -ForegroundColor Yellow
    Write-Host '    Re-run with -Install to copy the mod into the game and enable it.'
}
