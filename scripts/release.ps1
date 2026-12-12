<#
.SYNOPSIS
    Bump the crate version, verify, commit, tag and (unless -NoPush) push.

.DESCRIPTION
    Produces exactly the state the release workflow expects: a clean tree, a
    Cargo.toml version equal to the tag, and a tag named vX.Y.Z.

    The mod's runtime version string is injected from Cargo.toml at build time,
    so bumping here also updates `[RunwayMusic] v<version>` in UE4SS.log.

.PARAMETER Version
    New semantic version without the leading "v", e.g. 0.3.0.

.EXAMPLE
    pwsh -File scripts\release.ps1 -Version 0.3.0
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidatePattern('^\d+\.\d+\.\d+$')]
    [string]$Version,

    [switch]$SkipVerify,
    [switch]$NoPush
)

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$cargoToml = Join-Path $repoRoot 'Cargo.toml'
$tag = "v$Version"

function Write-Step {
    param([string]$Text)
    Write-Host "==> $Text" -ForegroundColor Cyan
}

function Invoke-Git {
    param([string[]]$Arguments)
    & git @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "git $($Arguments -join ' ') failed with exit code $LASTEXITCODE."
    }
}

Push-Location -LiteralPath $repoRoot
try {
    if (-not (Test-Path -LiteralPath (Join-Path $repoRoot '.git'))) {
        throw 'Not a git repository.'
    }
    if (& git status --porcelain) {
        throw 'Working tree is dirty. Commit or stash first.'
    }
    & git rev-parse --verify --quiet "refs/tags/$tag" | Out-Null
    if ($LASTEXITCODE -eq 0) {
        throw "Tag '$tag' already exists."
    }

    $branch = (& git rev-parse --abbrev-ref HEAD).Trim()
    if ($branch -eq 'HEAD') {
        throw 'Detached HEAD; check out a branch before releasing.'
    }

    $current = (Select-String -Path $cargoToml -Pattern '^version\s*=\s*"(?<version>[^"]+)"' |
        Select-Object -First 1).Matches[0].Groups['version'].Value
    if ($current -eq $Version) {
        Write-Host "    Cargo.toml already at $Version"
    }
    else {
        Write-Step "Bumping $current -> $Version"
        $text = Get-Content -LiteralPath $cargoToml -Raw
        $text = [regex]::Replace($text, '(?m)^version\s*=\s*"[^"]+"', "version = `"$Version`"", 1)
        Set-Content -LiteralPath $cargoToml -Value $text -Encoding utf8NoBOM
        # Refresh Cargo.lock with the new package version.
        & cargo check --quiet
        if ($LASTEXITCODE -ne 0) { throw 'cargo check failed after the version bump.' }
    }

    if (-not $SkipVerify) {
        Write-Step 'Running scripts\verify.ps1'
        & (Join-Path $PSScriptRoot 'verify.ps1')
        if ($LASTEXITCODE -ne 0) { throw 'verify.ps1 failed.' }
    }

    Write-Step "Committing and tagging $tag"
    Invoke-Git @('add', '-A')
    & git diff --cached --quiet
    if ($LASTEXITCODE -ne 0) {
        Invoke-Git @('commit', '-m', "RunwayMusic $Version")
    }
    else {
        Write-Host '    nothing to commit; tagging the current HEAD'
    }
    Invoke-Git @('tag', '-a', $tag, '-m', "RunwayMusic $Version")

    if ($NoPush) {
        Write-Host "    created $tag locally; push with: git push origin main --tags" -ForegroundColor Yellow
    }
    else {
        Write-Step 'Pushing branch and tag (this publishes the GitHub Release)'
        Invoke-Git @('push', 'origin', $branch)
        Invoke-Git @('push', 'origin', $tag)
    }
}
finally {
    Pop-Location
}
