<#
.SYNOPSIS
    Fetch the pinned UE4SS v3.0.1 sources and prepare everything `--features ue4ss` needs.

.DESCRIPTION
    Idempotent. Produces:
      SDK/RE-UE4SS/                              UE4SS source tree at the pinned v3.0.1 commit
      build/ue4ss-headers/                       pinned third-party headers (imgui, zydis, zycore, text edit)
      build/ue4ss-v3.0.1/.../bin/UE4SS.lib       import library generated from the official release DLL

    Safe to re-run: an existing clone is fetched/checked out to the pin, and the two
    prep scripts already short-circuit when their outputs are current.
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$sdkRoot = Join-Path $repoRoot 'SDK'
$ue4ssRoot = Join-Path $sdkRoot 'RE-UE4SS'
$expectedCommit = 'd935b5b23bac03b65c14ae38382b02007204cc2e'
$expectedTag = 'v3.0.1'

function Write-Step {
    param([string]$Text)
    Write-Host "==> $Text" -ForegroundColor Cyan
}

if (-not (Get-Command git -ErrorAction SilentlyContinue)) {
    throw 'git is required but was not found on PATH.'
}

New-Item -ItemType Directory -Force -Path $sdkRoot | Out-Null

if (-not (Test-Path -LiteralPath (Join-Path $ue4ssRoot '.git'))) {
    Write-Step "Cloning RE-UE4SS $expectedTag into SDK\RE-UE4SS"
    if (Test-Path -LiteralPath $ue4ssRoot) {
        # Only removed when it is not already a clone (e.g. an empty directory).
        $entries = Get-ChildItem -LiteralPath $ue4ssRoot -Force
        if ($entries.Count -gt 0) {
            throw "'$ue4ssRoot' exists, is not a git clone, and is not empty. Move it away and re-run."
        }
        Remove-Item -LiteralPath $ue4ssRoot -Force
    }
    & git clone --filter=blob:none --no-checkout https://github.com/UE4SS-RE/RE-UE4SS.git $ue4ssRoot
    if ($LASTEXITCODE -ne 0) { throw 'git clone failed.' }
}

Write-Step "Pinning RE-UE4SS to $expectedCommit"
& git -C $ue4ssRoot fetch --depth 1 origin $expectedCommit
if ($LASTEXITCODE -ne 0) { throw 'git fetch of the pinned commit failed.' }
& git -C $ue4ssRoot checkout --detach $expectedCommit
if ($LASTEXITCODE -ne 0) { throw 'git checkout of the pinned commit failed.' }

Write-Step 'Updating submodules (HTTPS rewrite for SSH URLs)'
# RE-UE4SS declares its submodules with git@github.com: URLs and CI has no SSH
# keys. Environment-scoped git config is inherited by every child git process,
# including the `git clone` processes `git submodule` spawns, which is why the
# rewrite cannot live in `.git/config` alone.
# Private submodules (UE4SS's UEPseudo) need a token with access; public ones
# work anonymously. `UE4SS_GIT_TOKEN` is read from the environment/CI secret.
$env:GIT_CONFIG_COUNT = '1'
if ($env:UE4SS_GIT_TOKEN) {
    $env:GIT_CONFIG_KEY_0 = "url.https://x-access-token:$($env:UE4SS_GIT_TOKEN)@github.com/.insteadOf"
}
else {
    $env:GIT_CONFIG_KEY_0 = 'url.https://github.com/.insteadOf'
}
$env:GIT_CONFIG_VALUE_0 = 'git@github.com:'
try {
    & git -C $ue4ssRoot submodule update --init --recursive --depth 1
    if ($LASTEXITCODE -ne 0) { throw 'submodule update failed.' }
}
finally {
    Remove-Item Env:GIT_CONFIG_COUNT, Env:GIT_CONFIG_KEY_0, Env:GIT_CONFIG_VALUE_0 -ErrorAction SilentlyContinue
}

Write-Step 'Preparing pinned third-party headers'
& (Join-Path $PSScriptRoot 'prepare-ue4ss-headers.ps1')
if ($LASTEXITCODE -ne 0) { throw 'prepare-ue4ss-headers.ps1 failed.' }

Write-Step 'Building the UE4SS import library'
& (Join-Path $PSScriptRoot 'build-ue4ss-sdk.ps1')
if ($LASTEXITCODE -ne 0) { throw 'build-ue4ss-sdk.ps1 failed.' }

Write-Step 'SDK ready'
Write-Host "    source: $ue4ssRoot"
Write-Host "    headers: $(Join-Path $repoRoot 'build\ue4ss-headers')"
Write-Host "    import lib: $(Join-Path $repoRoot 'build\ue4ss-v3.0.1\Output\Game__Shipping__Win64\bin\UE4SS.lib')"



