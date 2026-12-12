<#
.SYNOPSIS
    Compare a captured CSV against a reference beat list (the game's own gated beats).

.DESCRIPTION
    * takes the capture's beat train in absolute capture time,
    * searches where in the reference timeline the capture sits (playback may
      have started after the capture began, or mid-song),
    * reports precision / recall / F1, median interval and BPM.

    Reference files contain one beat time in seconds per line (song-absolute).
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string]$Capture,

    [Parameter(Mandatory)]
    [string]$Reference,

    [ValidateRange(0.01, 0.5)]
    [double]$Tolerance = 0.10
)

$ErrorActionPreference = 'Stop'

trap {
    Write-Host "compare-capture error at line $($_.InvocationInfo.ScriptLineNumber): $($_.Exception.Message)" -ForegroundColor Red
    exit 1
}

if (-not (Test-Path -LiteralPath $Capture)) { throw "capture not found: $Capture" }
if (-not (Test-Path -LiteralPath $Reference)) { throw "reference not found: $Reference" }

$rows = Import-Csv -LiteralPath $Capture
if (-not $rows) { throw 'capture CSV has no rows' }

$beats = @()
foreach ($row in $rows) {
    if ([int]$row.beat -eq 1) { $beats += [double]$row.t_ms / 1000.0 }
}
if ($beats.Count -lt 2) { throw 'capture has fewer than two beats' }

$referenceBeats = @(Get-Content -LiteralPath $Reference | Where-Object { $_.Trim() } | ForEach-Object { [double]$_ })
if ($referenceBeats.Count -eq 0) { throw 'reference has no beats' }
[Array]::Sort($referenceBeats)
$referenceArray = [double[]]$referenceBeats

function Find-NearbyHit {
    param([double]$Target)
    $index = [Array]::BinarySearch($referenceArray, $Target)
    if ($index -lt 0) { $index = -$index - 1 } # insertion point for a miss
    $best = [double]::MaxValue
    foreach ($candidate in @($index, ($index - 1), ($index - 2))) {
        if ($candidate -ge 0 -and $candidate -lt $referenceArray.Length) {
            $distance = [math]::Abs($referenceArray[$candidate] - $Target)
            if ($distance -lt $best) { $best = $distance }
        }
    }
    return $best
}

$span = $beats[-1] - $beats[0]
$captureStart = $beats[0]

# Where does the capture sit in the song? Search the whole capture span: the
# player may have started after the capture began or resumed mid-track.
$bestOffset = 0.0
$bestHits = -1
for ($offset = 0.0; $offset -le $span + 1.0; $offset += 0.01) {
    $hits = 0
    foreach ($beat in $beats) {
        if ((Find-NearbyHit -Target ($beat - $captureStart + $offset)) -le $Tolerance) { $hits++ }
    }
    if ($hits -gt $bestHits) {
        $bestHits = $hits
        $bestOffset = $offset
    }
}

$windowEnd = $bestOffset + $span
$referenceInWindow = @($referenceBeats | Where-Object { $_ -ge $bestOffset -and $_ -le $windowEnd })

$ourShifted = @($beats | ForEach-Object { $_ - $captureStart + $bestOffset })
[Array]::Sort($ourShifted)
$ourArray = [double[]]$ourShifted

$matchedReference = 0
foreach ($beat in $referenceInWindow) {
    $index = [Array]::BinarySearch($ourArray, $beat)
    if ($index -lt 0) { $index = -$index - 1 }
    $best = [double]::MaxValue
    foreach ($candidate in @($index, ($index - 1), ($index - 2))) {
        if ($candidate -ge 0 -and $candidate -lt $ourArray.Length) {
            $distance = [math]::Abs($ourArray[$candidate] - $beat)
            if ($distance -lt $best) { $best = $distance }
        }
    }
    if ($best -le $Tolerance) { $matchedReference++ }
}

$precision = $bestHits / $beats.Count
$recall = if ($referenceInWindow.Count) { $matchedReference / $referenceInWindow.Count } else { 0 }
$f1 = if ($precision + $recall -gt 0) { 2 * $precision * $recall / ($precision + $recall) } else { 0 }

$intervals = @()
for ($i = 1; $i -lt $beats.Count; $i++) { $intervals += $beats[$i] - $beats[$i - 1] }
$median = ($intervals | Sort-Object)[[int]($intervals.Count / 2)]
$bpm = if ($median -gt 0) { 60.0 / $median } else { 0 }

Write-Host ''
Write-Host ("captured beats     : {0}  ({1:N1} s span, first beat at {2:N2} s)" -f $beats.Count, $span, $beats[0])
Write-Host ("song starts at     : {0:N2} s into the capture" -f $bestOffset)
Write-Host ("reference in window: {0} beats" -f $referenceInWindow.Count)
Write-Host ("matched            : {0} of ours, {1} of the game" -f $bestHits, $matchedReference)
Write-Host ("median interval    : {0:N3} s  (~{1:N1} BPM)" -f $median, $bpm)
Write-Host ("precision {0:N3}  recall {1:N3}  F1 {2:N3}" -f $precision, $recall, $f1) -ForegroundColor Cyan

if ($bestOffset -gt 3.0) {
    Write-Host ''
    Write-Host 'note: playback started after the capture began. Re-run and press play at 0:00' -ForegroundColor Yellow
    Write-Host '      (or use -SpotifyUri) for a window that covers the whole reference.' -ForegroundColor Yellow
}
if ($median -gt 0.8) {
    Write-Host 'hint: one pulse every ~1 s matches the game''s own gate; a musical detector' -ForegroundColor Yellow
    Write-Host '      hits every beat (~0.48 s at 125 BPM) unless RUNWAY_MUSIC_FEEL=game.' -ForegroundColor Yellow
}

