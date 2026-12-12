[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$headerRoot = Join-Path $projectRoot 'build\ue4ss-headers'
$archiveRoot = Join-Path $projectRoot 'build\ue4ss-header-archives'
# These are the SDK's third-party header dependencies, not a rebuilt runtime.
$dependencies = @(
    @{ Name='imgui'; Repo='ocornut/imgui'; Commit='81160fee56027226bc80b48e196d0332f5541a8c'; Hash='F45AF49DA01EC187F16062B6BE0C3ED5DADE77A27217013B1207F455C19009FF'; Header='imgui.h' },
    @{ Name='imguitextedit'; Repo='UE4SS-RE/ImGuiColorTextEdit'; Commit='6d943aba9f7cef05da80b86dbb0253b63818f95c'; Hash='9B6A7EDC5BF85D4CA84D99C545CA2174541D588766B393404E1A88717FC5CD85'; Header='TextEditor.h' },
    @{ Name='zydis'; Repo='zyantific/zydis'; Commit='569320ad3c4856da13b9dbf1f0d9e20bda63870e'; Hash='D84774E10CAD915EE8077AF61DB251EFC5EBF817242B8A4364EDB1E4F9051E14'; Header='include\Zydis\Zydis.h' },
    @{ Name='zycore'; Repo='zyantific/zycore-c'; Commit='74620eefd233bec20daeb66e78e744ff06e273b7'; Hash='C1305FC2C820D14543EE21F8FA4555AC373C7BE55A0DE4AC16C15C14134AAF70'; Header='include\Zycore\Defines.h' }
)
New-Item -ItemType Directory -Force -Path $headerRoot, $archiveRoot | Out-Null
foreach ($dependency in $dependencies) {
    $sourceName = ($dependency.Repo.Split('/')[-1] + '-' + $dependency.Commit)
    $sourceRoot = Join-Path $headerRoot $sourceName
    $marker = Join-Path $sourceRoot '.runwaymp-provenance'
    $provenance = $dependency.Commit + "`n" + $dependency.Hash + "`n"
    if ((Test-Path -LiteralPath (Join-Path $sourceRoot $dependency.Header)) -and
        (Test-Path -LiteralPath $marker) -and
        [IO.File]::ReadAllText($marker) -ceq $provenance) { continue }
    $archivePath = Join-Path $archiveRoot ($dependency.Name + '.zip')
    if (!(Test-Path -LiteralPath $archivePath) -or
        (Get-FileHash -LiteralPath $archivePath).Hash -cne $dependency.Hash) {
        Invoke-WebRequest -Uri ('https://codeload.github.com/' + $dependency.Repo + '/zip/' + $dependency.Commit) -OutFile $archivePath
    }
    if ((Get-FileHash -LiteralPath $archivePath).Hash -cne $dependency.Hash) {
        throw "Pinned SDK header checksum mismatch: $($dependency.Name)."
    }
    Expand-Archive -LiteralPath $archivePath -DestinationPath $headerRoot -Force
    if (!(Test-Path -LiteralPath (Join-Path $sourceRoot $dependency.Header))) {
        throw "Pinned SDK header archive is incomplete: $($dependency.Name)."
    }
    [IO.File]::WriteAllText($marker, $provenance)
}
