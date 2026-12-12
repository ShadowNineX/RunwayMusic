<#
.SYNOPSIS
    Build the mod, package a release zip, push the tag, and publish it on GitHub.

.DESCRIPTION
    One command for a release. Publishing is done with `gh` from this machine;
    no GitHub Actions run is involved (the SDK needs UE4SS's private submodule).

      1. bumps the version (unless it already matches), runs the full gate, and
         creates the annotated tag locally (`release.ps1 -NoPush`),
      2. builds the DLL and stages `artifacts\RunwayMusic` (installs into the
         local game too, unless -NoDeploy or the game is running),
      3. zips `RunwayMusic-vX.Y.Z.zip` plus a SHA-256 file,
      4. pushes `main` + tag and creates the GitHub Release with both assets.
         Re-running for an existing release replaces its assets.

.PARAMETER Version
    Version to publish, e.g. 0.4.0. Defaults to the version in Cargo.toml.

.PARAMETER NoDeploy
    Do not copy the mod into the local Neodash install.

.PARAMETER DryRun
    Print what would happen without building, tagging, pushing, or publishing.

.PARAMETER NotesFile
    Markdown file with the release notes. A default body is generated otherwise.

.EXAMPLE
    pwsh -File scripts\publish.ps1 -Version 0.4.0

.EXAMPLE
    pwsh -File scripts\publish.ps1 -DryRun
#>
[CmdletBinding()]
param(
    [ValidatePattern('^\d+\.\d+\.\d+$')]
    [string]$Version,

    [switch]$NoDeploy,
    [switch]$DryRun,
    [string]$NotesFile
)

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$gameDll = 'G:\SteamLibrary\steamapps\common\Neodash\Runway\Binaries\Win64\Mods\RunwayMusic\dlls\main.dll'

function Write-Step {
    param([string]$Text)
    Write-Host "==> $Text" -ForegroundColor Cyan
}

function Write-Plan {
    param([string]$Text)
    Write-Host "dry run: $Text"
}

function Get-CargoVersion {
    (Select-String -Path (Join-Path $repoRoot 'Cargo.toml') -Pattern '^version\s*=\s*"(?<version>[^"]+)"' |
        Select-Object -First 1).Matches[0].Groups['version'].Value
}

Push-Location -LiteralPath $repoRoot
try {
    if (-not (Get-Command gh -ErrorAction SilentlyContinue)) {
        throw 'The GitHub CLI (gh) is required to publish. Install it and run `gh auth login`.'
    }
    if (& git status --porcelain) {
        throw 'Working tree is dirty. Commit or stash first.'
    }

    $cargoVersion = Get-CargoVersion
    $verified = $false
    if (-not $Version) { $Version = $cargoVersion }
    $tag = "v$Version"

    & git rev-parse --verify --quiet "refs/tags/$tag" | Out-Null
    $hasTag = $LASTEXITCODE -eq 0

    $releaseExists = $false
    & gh release view $tag --json url 2>$null | Out-Null
    if ($LASTEXITCODE -eq 0) {
        $releaseExists = $true
    }

    $zip = Join-Path $repoRoot "artifacts\RunwayMusic-$tag.zip"
    $sum = "$zip.sha256"

    if ($Version -ne $cargoVersion) {
        if ($DryRun) {
            Write-Plan "bump $cargoVersion -> $Version (release.ps1 -NoPush)"
        }
        else {
            Write-Step "Bumping $cargoVersion -> $Version"
            & (Join-Path $PSScriptRoot 'release.ps1') -Version $Version -NoPush
            if ($LASTEXITCODE -ne 0) { throw 'release.ps1 failed.' }
            $hasTag = $true
            $verified = $true
        }
    }
    elseif (-not $hasTag) {
        if ($DryRun) {
            Write-Plan "tag current HEAD as $tag"
        }
        else {
            Write-Step "Tagging current HEAD as $tag"
            & git tag -a $tag -m "RunwayMusic $Version"
            if ($LASTEXITCODE -ne 0) { throw "git tag $tag failed." }
            $hasTag = $true
        }
    }

    $deploy = -not $NoDeploy -and -not (Get-Process -Name 'Runway-Win64-Shipping' -ErrorAction SilentlyContinue)
    if ($DryRun) {
        Write-Plan "build + stage via pack.ps1$(if ($deploy) { ' -Install' })"
        Write-Plan "zip artifacts\RunwayMusic -> $zip + $sum"
        Write-Plan "push main and $tag"
        if ($releaseExists) {
            Write-Plan "upload assets to the existing release $tag (--clobber)"
        }
        else {
            Write-Plan "gh release create $tag"
        }
        return
    }

    if (-not $verified) {
        Write-Step 'Running scripts\verify.ps1'
        & (Join-Path $PSScriptRoot 'verify.ps1')
        if ($LASTEXITCODE -ne 0) { throw 'verify.ps1 failed.' }
    }

    Write-Step 'Building and staging the bundle'
    $packArgs = @{}
    if ($deploy) { $packArgs['Install'] = $true }
    & (Join-Path $PSScriptRoot 'pack.ps1') @packArgs
    if ($LASTEXITCODE -ne 0) { throw 'pack.ps1 failed.' }

    if (-not $deploy -and -not $NoDeploy) {
        Write-Host '    game is running; skipped the copy. Close it and run pack.ps1 -Install later.' -ForegroundColor Yellow
    }
    if ($deploy) {
        if ((Get-FileHash -LiteralPath $gameDll -Algorithm SHA256).Hash -ne
            (Get-FileHash -LiteralPath (Join-Path $repoRoot 'target\release\runway_music.dll') -Algorithm SHA256).Hash) {
            throw 'deployed DLL does not match the build.'
        }
        Write-Host '    installed into Mods\RunwayMusic.' -ForegroundColor Green
    }

    Write-Step "Packaging $zip"
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
    Compress-Archive -Path (Join-Path $repoRoot 'artifacts\RunwayMusic') -DestinationPath $zip -CompressionLevel Optimal
    $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash
    Set-Content -LiteralPath $sum -Value "$hash  RunwayMusic-$tag.zip" -Encoding ascii

    Write-Step "Pushing main and $tag"
    & git push origin main
    if ($LASTEXITCODE -ne 0) { throw 'git push main failed.' }
    & git push origin $tag
    if ($LASTEXITCODE -ne 0) { throw "git push $tag failed." }

    if (-not $NotesFile) {
        $NotesFile = Join-Path $env:TEMP "runwaymusic-$tag-notes.md"
        @"
UE4SS mod for Neodash that makes the game react to your system audio.

## Install
1. Download ``RunwayMusic-$tag.zip``.
2. Extract the ``RunwayMusic`` folder into ``<Neodash>\Runway\Binaries\Win64\Mods\``.
3. Ensure ``Mods\mods.txt`` contains ``RunwayMusic : 1``.
4. Launch Neodash and play music in another app.

Requires UE4SS v3.0.1 and Windows 10 2004+ (process loopback). ``UE4SS.log`` shows ``source=2`` when the game's own audio is excluded.

## What it does
- Captures system audio with the game excluded (no feedback loop).
- Drives ``effectsController_C.beatValue``, ``onSoftBeat``/``onHardBeat``, and the eight track-visualizer bands.
- F9 toggles system audio vs vanilla in-game music.
- Tuning via ``RUNWAY_MUSIC_*`` environment variables (see README).
"@ | Set-Content -LiteralPath $NotesFile -Encoding utf8NoBOM
    }

    if ($releaseExists) {
        Write-Step "Updating the existing release $tag"
        & gh release upload $tag $zip $sum --clobber
        if ($LASTEXITCODE -ne 0) { throw 'gh release upload failed.' }
        & gh release edit $tag --title "RunwayMusic $tag" --notes-file $NotesFile
        if ($LASTEXITCODE -ne 0) { throw 'gh release edit failed.' }
    }
    else {
        Write-Step "Publishing $tag"
        & gh release create $tag $zip $sum --title "RunwayMusic $tag" --notes-file $NotesFile
        if ($LASTEXITCODE -ne 0) { throw 'gh release create failed.' }
    }

    Write-Host ''
    Write-Host "Released: $(gh release view $tag --json url --jq .url)" -ForegroundColor Green
}
finally {
    Pop-Location
}

