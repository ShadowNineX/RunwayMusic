<#
.SYNOPSIS
    Compare a captured CSV against a reference beat list (the game's own gated beats).

.DESCRIPTION
    * finds song position 0 as the first sustained audible frame in the capture,
    * rebases the capture's beat times to that point,
    * searches a small residual offset (Spotify/output latency),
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
    [double]$Tolerance = 0.10,

    [ValidateRange(0.0, 1.0)]
    [double]$StartThreshold = 0.01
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

# Song position 0: first frame whose rms clears the threshold and stays there
# for a few frames (music, not a UI click).
$startMs = $null
for ($i = 0; $i -lt $rows.Count - 6; $i++) {
    $ok = $true
    for ($j = 0; $j -lt 5; $j++) {
        if ([double]$rows[$i + $j].rms -lt $StartThreshold) { $ok = $false; break }
    }
    if ($ok) { $startMs = [double]$rows[$i].t_ms; break }
}
if ($null -eq $startMs) { throw "no audible start found (rms >= $StartThreshold)" }

$beats = @()
foreach ($row in $rows) {
    if ([int]$row.beat -eq 1) {
        $beats += ([double]$row.t_ms - $startMs) / 1000.0
    }
}

$referenceBeats = @(Get-Content -LiteralPath $Reference | Where-Object { $_.Trim() } | ForEach-Object { [double]$_ })
if ($referenceBeats.Count -eq 0) { throw 'reference has no beats' }
[Array]::Sort($referenceBeats)
$referenceArray = [double[]]$referenceBeats

function Measure-Match {
    param([double]$Shift)
    $hit = 0
    foreach ($beat in $beats) {
        $target = $beat + $Shift
        $index = [Array]::BinarySearch($referenceArray, $target)
        $best = [double]::MaxValue
        foreach ($candidate in @($index, ($index - 1), ($index - 2))) {
            if ($candidate -ge 0 -and $candidate -lt $referenceArray.Length) {
                $distance = [math]::Abs($referenceArray[$candidate] - $target)
                if ($distance -lt $best) { $best = $distance }
            }
        }
        if ($best -le $Tolerance) { $hit++ }
    }
    return $hit
}

$bestShift = 0.0
$bestHits = -1
for ($shift = -0.5; $shift -le 0.5001; $shift += 0.01) {
    $hits = Measure-Match -Shift $shift
    if ($hits -gt $bestHits) {
        $bestHits = $hits
        $bestShift = [math]::Round($shift, 2)
    }
}

$matchedReference = 0
foreach ($beat in $referenceBeats) {
    $shifted = $beat - $bestShift
    if ($beats | Where-Object { [math]::Abs($_ - $shifted) -le $Tolerance } | Select-Object -First 1) {
        $matchedReference++
    }
}

$precision = if ($beats.Count) { $bestHits / $beats.Count } else { 0 }
$recall = $matchedReference / $referenceBeats.Count
$f1 = if ($precision + $recall -gt 0) { 2 * $precision * $recall / ($precision + $recall) } else { 0 }

$intervals = @()
for ($i = 1; $i -lt $beats.Count; $i++) { $intervals += $beats[$i] - $beats[$i - 1] }
$median = if ($intervals.Count) { ($intervals | Sort-Object)[[int]($intervals.Count / 2)] } else { 0 }
$bpm = if ($median -gt 0) { 60.0 / $median } else { 0 }

Write-Host ''
Write-Host ("song start      : {0:N0} ms (first sustained rms >= {1})" -f $startMs, $StartThreshold)
Write-Host ("captured beats  : {0}  ({1:N1} s span)" -f $beats.Count, (($beats[-1] - $beats[0])))
Write-Host ("reference beats : {0}" -f $referenceBeats.Count)
Write-Host ("residual shift  : {0:N2} s" -f $bestShift)
Write-Host ("matched         : {0} / {1}" -f $bestHits, $matchedReference)
Write-Host ("median interval : {0:N3} s  (~{1:N1} BPM)" -f $median, $bpm)
Write-Host ("precision {0:N3}  recall {1:N3}  F1 {2:N3}" -f $precision, $recall, $f1) -ForegroundColor Cyan
