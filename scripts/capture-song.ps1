<#
.SYNOPSIS
    Capture system audio to a CSV so it can be compared with the game's NRT data.

.DESCRIPTION
    Runs the dev harness with `--csv`, which logs one row per analysed frame
    (stream time, beat flag, beat counter, strength, rms, peak, 8 bands).

    Start the capture first, then press play on the song from 0:00 after the
    prompt. The leading silence is what lets `compare-capture.ps1` find the true
    song position 0 before rebasing every timestamp.

.EXAMPLE
    pwsh -File scripts\capture-song.ps1 -Name showdown -Seconds 120
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidatePattern('^[A-Za-z0-9._-]+$')]
    [string]$Name,

    [ValidateRange(5, 600)]
    [int]$Seconds = 120,

    [string]$OutputDirectory = 'captures'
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
    finally {
        Pop-Location
    }
}

$outDir = Join-Path $repoRoot $OutputDirectory
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
$csv = Join-Path $outDir "$Name.csv"

$process = Start-Process -FilePath $exe -ArgumentList @('--quiet', '--csv', $csv) -NoNewWindow -PassThru

Write-Host ''
Write-Host 'Capture is running. Leave about two seconds of silence,' -ForegroundColor Yellow
Write-Host 'then press play on the song from 0:00 and let it run.' -ForegroundColor Yellow
Write-Host "Recording for $Seconds s -> $csv" -ForegroundColor Cyan
Write-Host ''

try {
    $deadline = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 500
        if ($process.HasExited) { break }
    }
}
finally {
    if (-not $process.HasExited) {
        Stop-Process -Id $process.Id -Force
    }
    Start-Sleep -Milliseconds 300
}

$rows = 0
if (Test-Path -LiteralPath $csv) {
    $rows = [math]::Max(0, (Get-Content -LiteralPath $csv | Measure-Object -Line).Lines - 1)
}

Write-Host ''
Write-Host "Captured $rows frames." -ForegroundColor Green
Write-Host "Compare with: pwsh -File scripts\compare-capture.ps1 -Capture '$csv' -Reference data\reference\showdown_beats.csv"
