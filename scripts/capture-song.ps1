<#
.SYNOPSIS
    Capture system audio to a CSV so it can be compared with the game's NRT data.

.DESCRIPTION
    Runs the dev harness with `--csv`, logging one row per analysed frame.

    Two ways to start the song at 0:00:

    * `-SpotifyUri spotify:track:<id>` launches playback automatically a couple of
      seconds after capture starts (the leading silence is trimmed by the compare
      script).
    * otherwise the script counts you in: 3, 2, 1, PLAY.

.EXAMPLE
    pwsh -File scripts\capture-song.ps1 -Name showdown -Seconds 120 `
      -SpotifyUri spotify:track:6RcQOut9fWL6FSqeIr5M1r

.EXAMPLE
    pwsh -File scripts\capture-song.ps1 -Name showdown
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidatePattern('^[A-Za-z0-9._-]+$')]
    [string]$Name,

    [ValidateRange(5, 900)]
    [int]$Seconds = 120,

    [string]$OutputDirectory = 'captures',

    # Optional Spotify URI/URL to start automatically after the capture is live.
    [string]$SpotifyUri,

    # Silence (seconds) written before playback starts; trimmed by the compare script.
    [ValidateRange(0, 10)]
    [int]$LeadSeconds = 2
)

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $repoRoot 'target\release\runway-music-cli.exe'
if (-not (Test-Path -LiteralPath $exe)) {
    Write-Host 'Building the dev harness...' -ForegroundColor Cyan
    Push-Location -LiteralPath $repoRoot
    try {
        & cargo build --release
        if ($LASTEXITCODE -ne 0) { throw 'cargo build --release failed.' }
    }
    finally { Pop-Location }
}

$outDir = Join-Path $repoRoot $OutputDirectory
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
$csv = Join-Path $outDir "$Name.csv"

$process = Start-Process -FilePath $exe -ArgumentList @('--quiet', '--csv', $csv) -NoNewWindow -PassThru
Start-Sleep -Milliseconds 800

if ($SpotifyUri) {
    if ($SpotifyUri -notmatch '^(spotify:|https://open\.spotify\.com/)') {
        Stop-Process -Id $process.Id -Force
        throw "SpotifyUri must start with 'spotify:' or 'https://open.spotify.com/'."
    }
    Write-Host "Capture live. Starting playback in $LeadSeconds s..." -ForegroundColor Yellow
    Start-Sleep -Seconds $LeadSeconds
    Start-Process $SpotifyUri
    Write-Host 'Playback launched. Leave it playing; the capture ends automatically.' -ForegroundColor Green
}
else {
    Write-Host ''
    Write-Host 'Capture is live. Get ready to press play from 0:00...' -ForegroundColor Yellow
    for ($s = 3; $s -ge 1; $s--) {
        Write-Host "  $s..." -ForegroundColor Yellow
        Start-Sleep -Seconds 1
    }
    Write-Host '  PLAY NOW' -ForegroundColor Green
}

Write-Host ''
Write-Host "Recording for $Seconds s -> $csv" -ForegroundColor Cyan

try {
    $deadline = (Get-Date).AddSeconds($Seconds)
    $lastShown = -1
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 500
        if ($process.HasExited) { break }
        $left = [int][math]::Ceiling(($deadline - (Get-Date)).TotalSeconds)
        if ($left -ne $lastShown -and $left % 10 -eq 0) {
            $lastShown = $left
            Write-Host "  ${left}s left"
        }
    }
}
finally {
    if (-not $process.HasExited) { Stop-Process -Id $process.Id -Force }
    Start-Sleep -Milliseconds 300
}

$rows = 0
if (Test-Path -LiteralPath $csv) {
    $rows = [math]::Max(0, (Get-Content -LiteralPath $csv | Measure-Object -Line).Lines - 1)
}

Write-Host ''
Write-Host "Captured $rows frames." -ForegroundColor Green
Write-Host 'Score it against the game with:' -ForegroundColor Cyan
Write-Host "  pwsh -File scripts\compare-capture.ps1 -Capture '$csv' -Reference data\reference\showdown_beats.csv"
Write-Host 'Prefer the game-like pulse cadence? Set RUNWAY_MUSIC_FEEL=game before capturing.'
