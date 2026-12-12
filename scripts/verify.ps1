<#
.SYNOPSIS
    Local gate that mirrors CI: format, lint, tests, release build, native mod build.

.DESCRIPTION
    Use before pushing. The native stage is skipped with a warning when the UE4SS SDK
    has not been bootstrapped yet (run tools/bootstrap-sdk.ps1 once).
#>
[CmdletBinding()]
param(
    [switch]$SkipNative
)

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$sdkLib = Join-Path $repoRoot 'build\ue4ss-v3.0.1\Output\Game__Shipping__Win64\bin\UE4SS.lib'

function Write-Step {
    param([string]$Text)
    Write-Host "==> $Text" -ForegroundColor Cyan
}

function Invoke-Cargo {
    param([string[]]$Arguments)
    & cargo @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "cargo $($Arguments -join ' ') failed with exit code $LASTEXITCODE."
    }
}

Push-Location -LiteralPath $repoRoot
try {
    Write-Step 'cargo fmt --all --check'
    Invoke-Cargo @('fmt', '--all', '--check')

    Write-Step 'cargo clippy --all-targets -- -D warnings'
    Invoke-Cargo @('clippy', '--all-targets', '--', '-D', 'warnings')

    Write-Step 'cargo test'
    Invoke-Cargo @('test')

    Write-Step 'cargo build --release'
    Invoke-Cargo @('build', '--release')

    $hasSdk = (Test-Path -LiteralPath $sdkLib) -and (Test-Path -LiteralPath (Join-Path $repoRoot 'build\ue4ss-headers'))
    if ($SkipNative -or -not $hasSdk) {
        Write-Host '    native mod build skipped (no SDK yet, or -SkipNative).' -ForegroundColor Yellow
        if (-not $SkipNative) {
            Write-Host '    run tools\bootstrap-sdk.ps1 to enable it.' -ForegroundColor Yellow
        }
    }
    else {
        Write-Step 'cargo build --release --features ue4ss'
        Invoke-Cargo @('build', '--release', '--features', 'ue4ss')

        Write-Step 'checking mod exports'
        $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
        $dumpbin = if (Test-Path -LiteralPath $vswhere) {
            (& $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -find 'VC\Tools\MSVC\**\bin\Hostx64\x64\dumpbin.exe' | Select-Object -First 1)
        }
        if ([string]::IsNullOrWhiteSpace($dumpbin)) {
            throw 'dumpbin.exe was not found; install the Visual C++ x64 build tools.'
        }
        $exports = (& $dumpbin /nologo /exports (Join-Path $repoRoot 'target\release\runway_music.dll')) -join "`n"
        foreach ($symbol in @('start_mod', 'uninstall_mod', 'runway_music_poll')) {
            if ($exports -notmatch [regex]::Escape($symbol)) {
                throw "exported symbol '$symbol' is missing from the mod DLL."
            }
        }
        Write-Host '    exports ok: start_mod, uninstall_mod, runway_music_*'
    }

    Write-Step 'All checks passed'
}
finally {
    Pop-Location
}
