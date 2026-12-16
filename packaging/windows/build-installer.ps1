# Build the Windows release artifacts into $OutDir:
#   oneiric-<version>-windows-x86_64.zip        the update payload (one version directory)
#   oneiric-<version>-windows-x86_64-setup.exe  the per-user installer
# Used by `just installer` and by .github/workflows/release.yml.
#
# Needs Inno Setup 6 (ISCC.exe). It is looked up in $env:ISCC, on PATH, then in
# the default install folders. GitHub's windows-latest image ships it.

param(
    [string]$OutDir = "target/dist",
    # Use binaries already in target/release instead of building them.
    [switch]$NoBuild
)

$ErrorActionPreference = 'Stop'
Set-Location (Resolve-Path "$PSScriptRoot/../..")

$meta = cargo metadata --format-version 1 --no-deps | ConvertFrom-Json
$version = ($meta.packages | Where-Object name -eq 'oneiric-update').version
if (-not $version) { throw 'could not read the workspace version' }

if (-not $NoBuild) {
    cargo build --release --locked -p oneiric-server -p oneiric -p oneiric-update
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path
$stage = Join-Path $OutDir 'stage'
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Path $stage | Out-Null

$payload = 'oneiric.exe', 'oneiricd.exe', 'oneiric-updater.exe'
foreach ($exe in $payload + 'oneiric-launcher.exe') {
    Copy-Item "target/release/$exe" $stage
}

# The update archive holds exactly one version directory's files. The
# launcher is not in it: updates never replace the launcher.
$zip = Join-Path $OutDir "oneiric-$version-windows-x86_64.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path ($payload | ForEach-Object { Join-Path $stage $_ }) -DestinationPath $zip

$iscc = $env:ISCC
if (-not $iscc) { $iscc = (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source }
if (-not $iscc) {
    $iscc = @(
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
        "$env:ProgramFiles\Inno Setup 6\ISCC.exe",
        "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $iscc) { throw 'ISCC.exe (Inno Setup 6) not found; install it or set $env:ISCC' }

& $iscc /Q "/DAppVersion=$version" "/DSourceDir=$stage" "/DOutputDir=$OutDir" 'packaging/windows/oneiric.iss'
if ($LASTEXITCODE -ne 0) { throw 'ISCC failed' }

Get-ChildItem $OutDir -File | ForEach-Object { "$($_.Name)  $($_.Length) bytes" }
