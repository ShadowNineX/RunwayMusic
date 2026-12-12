[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

$projectRoot = Split-Path -Parent $PSScriptRoot
$ue4ssRoot = Join-Path $projectRoot 'SDK\RE-UE4SS'
$expectedCommit = 'd935b5b23bac03b65c14ae38382b02007204cc2e'
$releaseUri = 'https://github.com/UE4SS-RE/RE-UE4SS/releases/download/v3.0.1/UE4SS_v3.0.1.zip'
$releaseSha256 = '4B47D4BCEDDD2F561A4E395BFA00924CCFC945AF576A2D0C613E6537846C57EC'
$sdkOutput = Join-Path $projectRoot 'build\ue4ss-v3.0.1\Output\Game__Shipping__Win64\bin'
$importLibrary = Join-Path $sdkOutput 'UE4SS.lib'
$definitionPath = Join-Path $sdkOutput 'UE4SS-v3.0.1.def'
$provenancePath = Join-Path $sdkOutput 'UE4SS-v3.0.1.provenance'
$provenance = "commit=$expectedCommit`narchive_sha256=$releaseSha256`n"

$actualCommit = (& git -C $ue4ssRoot rev-parse HEAD).Trim()
if ($actualCommit -ne $expectedCommit) {
    throw "UE4SS must be pinned to v3.0.1 ($expectedCommit); found $actualCommit."
}

if ((Test-Path -LiteralPath $importLibrary) -and
    (Test-Path -LiteralPath $provenancePath) -and
    ((Get-Content -LiteralPath $provenancePath -Raw) -eq $provenance)) {
    exit 0
}

$vswhere = 'C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe'
$dumpbin = if (Test-Path -LiteralPath $vswhere) {
    (& $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -find 'VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe' | Select-Object -First 1)
}
if ([string]::IsNullOrWhiteSpace($dumpbin)) {
    $dumpbin = (Get-ChildItem 'C:\Program Files\Microsoft Visual Studio' -Recurse -Filter dumpbin.exe -ErrorAction Stop |
        Where-Object { $_.FullName -match '\\Hostx64\\x64\\dumpbin\.exe$' } |
        Select-Object -First 1 -ExpandProperty FullName)
}
if ([string]::IsNullOrWhiteSpace($dumpbin)) {
    throw 'Visual C++ dumpbin.exe was not found. Install the Visual Studio C++ x64 build tools.'
}
$lib = Join-Path (Split-Path -Parent $dumpbin) 'lib.exe'
if (-not (Test-Path -LiteralPath $lib)) {
    throw 'Visual C++ lib.exe was not found next to dumpbin.exe.'
}
$temporaryRoot = [System.IO.Path]::GetFullPath([System.IO.Path]::GetTempPath())
$temporaryDirectory = [System.IO.Path]::GetFullPath((Join-Path $temporaryRoot ("RunwayMP-UE4SS-" + [Guid]::NewGuid().ToString('N'))))
if (-not $temporaryDirectory.StartsWith($temporaryRoot, [System.StringComparison]::OrdinalIgnoreCase) -or
    $temporaryDirectory -eq $temporaryRoot) {
    throw 'Refusing to use an unsafe temporary directory.'
}
$archivePath = Join-Path $temporaryDirectory 'UE4SS_v3.0.1.zip'
$dllPath = Join-Path $temporaryDirectory 'UE4SS.dll'

New-Item -ItemType Directory -Path $temporaryDirectory | Out-Null
try {
    Invoke-WebRequest -Uri $releaseUri -OutFile $archivePath
    $actualSha256 = (Get-FileHash -LiteralPath $archivePath -Algorithm SHA256).Hash
    if ($actualSha256 -ne $releaseSha256) {
        throw "Official UE4SS v3.0.1 archive checksum mismatch: expected $releaseSha256, got $actualSha256."
    }

    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [System.IO.Compression.ZipFile]::OpenRead($archivePath)
    try {
        $entry = $archive.Entries | Where-Object { $_.FullName -eq 'UE4SS.dll' } | Select-Object -First 1
        if ($null -eq $entry) {
            throw 'Official UE4SS v3.0.1 archive did not contain UE4SS.dll.'
        }
        [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $dllPath, $true)
    }
    finally {
        $archive.Dispose()
    }

    $exports = & $dumpbin /exports $dllPath
    $exportNames = foreach ($line in $exports) {
        if ($line -match '^\s*\d+\s+[0-9A-F]+\s+[0-9A-F]+\s+(\S+)') {
            $Matches[1]
        }
    }
    $exportNames = $exportNames | Sort-Object -Unique
    if ($exportNames.Count -eq 0) {
        throw 'Could not read UE4SS exports from the official v3.0.1 DLL.'
    }

    New-Item -ItemType Directory -Path $sdkOutput -Force | Out-Null
    @('LIBRARY UE4SS', 'EXPORTS') + $exportNames | Set-Content -LiteralPath $definitionPath -Encoding ascii
    & $lib "/def:$definitionPath" '/machine:x64' "/out:$importLibrary"
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $importLibrary)) {
        throw 'Unable to create the UE4SS v3.0.1 import library.'
    }
    Set-Content -LiteralPath $provenancePath -Value $provenance -Encoding ascii -NoNewline
}
finally {
    if ($temporaryDirectory.StartsWith($temporaryRoot, [System.StringComparison]::OrdinalIgnoreCase) -and
        $temporaryDirectory -ne $temporaryRoot -and
        (Test-Path -LiteralPath $temporaryDirectory)) {
        Remove-Item -LiteralPath $temporaryDirectory -Recurse -Force
    }
}
