<#
.SYNOPSIS
    Compare a capture with the game's gated beat list and optional NRT bands.

.DESCRIPTION
    Audio start is the first of six consecutive frames above the RMS threshold.
    Search within two seconds of that capture time for the best alignment.
    Song time = capture time - alignment offset.

    -Reference contains song-absolute beat times in seconds, one per line.
    -BandReference contains a "# max" header and 10 ms rows of time and eight
    dB values. With it, maximise mean Pearson correlation before scoring beats.
    Without it, approximate alignment by maximising beat hits.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string]$Capture,

    [Parameter(Mandatory)]
    [string]$Reference,

    [ValidateRange(0.01, 0.5)]
    [double]$Tolerance = 0.10,

    [string]$BandReference
)

$ErrorActionPreference = 'Stop'

trap {
    Write-Host "compare-capture error at line $($_.InvocationInfo.ScriptLineNumber): $($_.Exception.Message)" -ForegroundColor Red
    exit 1
}

if (-not (Test-Path -LiteralPath $Capture)) { throw "capture not found: $Capture" }
if (-not (Test-Path -LiteralPath $Reference)) { throw "reference not found: $Reference" }
if ($BandReference -and -not (Test-Path -LiteralPath $BandReference)) { throw "band reference not found: $BandReference" }

$rows = @(Import-Csv -LiteralPath $Capture)
if (-not $rows.Count) { throw 'capture CSV has no rows' }

$maxRms = 0.0
foreach ($row in $rows) { $maxRms = [math]::Max($maxRms, [double]$row.rms) }
$threshold = [math]::Max(0.008, 0.15 * $maxRms)
$run = 0
for ($i = 0; $i -lt $rows.Count; $i++) {
    if ([double]$rows[$i].rms -gt $threshold) { $run++ } else { $run = 0 }
    if ($run -eq 6) { break }
}
if ($run -lt 6) { throw 'no audio start found (need six consecutive frames above the RMS threshold)' }
$audioStart = [double]$rows[$i - 5].t_ms / 1000.0
$span = [double]$rows[-1].t_ms / 1000.0 - $audioStart

Write-Host ''
Write-Host ("audio start        : {0:N3} s into the capture" -f $audioStart)

[double[]]$beats = foreach ($row in $rows) {
    if ([int]$row.beat -eq 1) { [double]$row.t_ms / 1000.0 }
}
if ($beats.Count -lt 2) { throw 'capture has fewer than two beats' }

[double[]]$referenceBeats = @(Get-Content -LiteralPath $Reference | Where-Object { $_.Trim() })
if (-not $referenceBeats.Count) { throw 'reference has no beats' }
[Array]::Sort($referenceBeats)

function Get-HitCount {
    param([double[]]$Beats, [double[]]$Against, [double]$Offset = 0.0)

    $hits = 0
    foreach ($beat in $Beats) {
        $target = $beat - $Offset
        $index = [Array]::BinarySearch($Against, $target)
        if ($index -lt 0) { $index = -$index - 1 }
        # The nearest beat is either at the insertion point or immediately before it.
        if (($index -lt $Against.Length -and $Against[$index] - $target -le $Tolerance + 1e-10) -or
            ($index -gt 0 -and $target - $Against[$index - 1] -le $Tolerance + 1e-10)) {
            $hits++
        }
    }
    return $hits
}

if ($BandReference) {
    # Compile only the inner loop. Even a minute of audio takes ~20 million band updates.
    Add-Type -TypeDefinition @'
using System;

public static class RunwayBandComparison
{
    public static double[] Correlate(double[][] frames, double[][] spectrum, double offset)
    {
        double first = spectrum[0][0], last = spectrum[spectrum.Length - 1][0];
        var meanX = new double[8];
        var meanY = new double[8];
        var xx = new double[8];
        var yy = new double[8];
        var xy = new double[8];
        int n = 0;
        foreach (var frame in frames)
        {
            double time = frame[0] - offset;
            if (time < first || time > last) continue;
            var sample = spectrum[(int)Math.Round((time - first) * 100)];
            n++;
            // Online centred sums keep the variance of a constant band exactly zero.
            for (int b = 0; b < 8; b++)
            {
                double x = frame[b + 1], y = sample[b + 1];
                double dx = x - meanX[b], dy = y - meanY[b];
                meanX[b] += dx / n;
                meanY[b] += dy / n;
                xx[b] += dx * (x - meanX[b]);
                yy[b] += dy * (y - meanY[b]);
                xy[b] += dx * (y - meanY[b]);
            }
        }
        var result = new double[8];
        for (int b = 0; b < 8; b++)
        {
            if (xx[b] <= 0 || yy[b] <= 0) return null;
            result[b] = xy[b] / Math.Sqrt(xx[b] * yy[b]);
        }
        return result;
    }
}
'@
    $lines = @(Get-Content -LiteralPath $BandReference)
    if ($lines.Count -lt 3 -or $lines[0] -notmatch '^# max (.+)$') { throw 'expected a # max header and at least two NRT rows' }
    [double[]]$maxima = $Matches[1].Split(',')
    if ($maxima.Count -ne 8 -or ($maxima -le -90).Count) { throw 'expected eight band maxima above -90 dB' }
    [double[][]]$spectrum = for ($i = 1; $i -lt $lines.Count; $i++) {
        [double[]]$sample = $lines[$i].Split(',')
        if ($sample.Count -ne 9) { throw "expected a timestamp and eight bands on NRT line $($i + 1)" }
        for ($b = 0; $b -lt 8; $b++) {
            $value = ($sample[$b + 1] + 90) / ($maxima[$b] + 90)
            $sample[$b + 1] = [math]::Clamp($value, 0.0, 1.0) / 2
        }
        ,$sample
    }
    [double[][]]$frames = foreach ($row in $rows) {
        ,([double[]]@(([double]$row.t_ms / 1000.0), $row.b0, $row.b1, $row.b2, $row.b3, $row.b4, $row.b5, $row.b6, $row.b7))
    }
}

# Integer steps keep both endpoints on the grid. Prefer the smaller correction on ties.
$bestScore = [double]::NegativeInfinity
$bestStep = 0
for ($step = -200; $step -le 200; $step++) {
    $offset = $audioStart + $step / 100.0
    if ($BandReference) {
        $correlations = [RunwayBandComparison]::Correlate($frames, $spectrum, $offset)
        if ($null -eq $correlations) { continue }
        $score = ($correlations | Measure-Object -Average).Average
    }
    else {
        $score = Get-HitCount -Beats $beats -Against $referenceBeats -Offset $offset
    }
    if ($score -gt $bestScore -or ($score -eq $bestScore -and [math]::Abs($step) -lt [math]::Abs($bestStep))) {
        $bestScore = $score
        $bestStep = $step
        $bestOffset = $offset
        if ($BandReference) { $bestCorrelations = $correlations }
    }
}
if ($bestScore -eq [double]::NegativeInfinity) { throw 'no overlap with nonzero variance in all eight bands' }

# Preserve inclusive window boundaries at the capture clock's millisecond precision.
$songPosition = [math]::Round($audioStart - $bestOffset, 3)
$windowEnd = [math]::Round($songPosition + $span, 3)
$referenceInWindow = @($referenceBeats | Where-Object { $_ -ge $songPosition -and $_ -le $windowEnd })
$matchedOurs = Get-HitCount -Beats $beats -Against $referenceBeats -Offset $bestOffset
$matchedReference = Get-HitCount -Beats $referenceInWindow -Against $beats -Offset (-$bestOffset)

$precision = $matchedOurs / $beats.Count
$recall = if ($referenceInWindow.Count) { $matchedReference / $referenceInWindow.Count } else { 0 }
$f1 = if ($precision + $recall -gt 0) { 2 * $precision * $recall / ($precision + $recall) } else { 0 }

[double[]]$intervals = for ($i = 1; $i -lt $beats.Count; $i++) { $beats[$i] - $beats[$i - 1] }
[Array]::Sort($intervals)
$middle = $intervals.Count -shr 1
$median = if ($intervals.Count % 2) { $intervals[$middle] } else { ($intervals[$middle - 1] + $intervals[$middle]) / 2 }
$bpm = if ($median -gt 0) { 60.0 / $median } else { 0 }

$method = if ($BandReference) { 'bands' } else { 'approximate, beat hits' }
Write-Host ("alignment offset   : {0:N3} s ({1})" -f $bestOffset, $method)
if ($songPosition -ge 0.5) {
    Write-Host ("playback started ~{0:N2} s into the track" -f $songPosition)
}
elseif ($songPosition -lt 0) {
    Write-Host ("capture began mid-track by ~{0:N2} s" -f [math]::Abs($songPosition))
}
if ($BandReference) {
    $values = ($bestCorrelations | ForEach-Object { '{0:N2}' -f $_ }) -join ', '
    Write-Host ("band correlation   : mean {0:N3} ({1})" -f $bestScore, $values) -ForegroundColor Cyan
}
Write-Host ("captured beats     : {0}  ({1:N1} s span, first beat at {2:N2} s)" -f $beats.Count, $span, $beats[0])
Write-Host ("reference in window: {0} beats" -f $referenceInWindow.Count)
Write-Host ("matched            : {0} of ours, {1} of the game" -f $matchedOurs, $matchedReference)
Write-Host ("median interval    : {0:N3} s  (~{1:N1} BPM)" -f $median, $bpm)
Write-Host ("precision {0:N3}  recall {1:N3}  F1 {2:N3}" -f $precision, $recall, $f1) -ForegroundColor Cyan

if ($median -gt 0.8) {
    Write-Host 'hint: one pulse every ~1 s matches the game''s own gate; a musical detector' -ForegroundColor Yellow
    Write-Host '      hits every beat (~0.48 s at 125 BPM) unless RUNWAY_MUSIC_FEEL=game.' -ForegroundColor Yellow
}
