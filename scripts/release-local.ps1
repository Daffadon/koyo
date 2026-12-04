# Build Koyo Windows release assets locally when GitHub Actions is unavailable.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts/release-local.ps1
#   powershell -ExecutionPolicy Bypass -File scripts/release-local.ps1 -SkipTests
#   powershell -ExecutionPolicy Bypass -File scripts/release-local.ps1 -OutDir dist -SkipInstaller
#
# Windows PowerShell 5.1 is enough; PowerShell 7 (pwsh) is optional.
param(
    [switch]$SkipTests,
    [switch]$SkipInstaller,
    [string]$OutDir = "dist"
)

$ErrorActionPreference = "Stop"
Set-Location (Split-Path $PSScriptRoot -Parent)

$version = (Select-String -Path "koyo/Cargo.toml" -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$root = (Get-Location).Path
$exe = Join-Path $root "target\release\koyo.exe"
$out = Join-Path $root $OutDir
New-Item -ItemType Directory -Force -Path $out | Out-Null

Write-Host "==> Version $version"

if (-not $SkipTests) {
    Write-Host "==> Tests"
    cargo test --workspace --locked
    if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }
}

Write-Host "==> Building Windows x64"
cargo build --locked --release -p koyo
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

Write-Host "==> Packaging zip"
$zip = Join-Path $out "koyo-windows-x64.zip"
Compress-Archive -Path $exe -DestinationPath $zip -Force

if (-not $SkipInstaller) {
    Write-Host "==> Building installer"
    $makensis = @(
        (Get-Command makensis.exe -ErrorAction SilentlyContinue).Source,
        "${env:ProgramFiles(x86)}\NSIS\makensis.exe",
        "$env:ProgramFiles\NSIS\makensis.exe"
    ) | Where-Object { $_ -and (Test-Path -LiteralPath $_ -PathType Leaf) } | Select-Object -First 1
    if ($makensis) {
        $icon = Join-Path $root "koyo\assets\koyo.ico"
        $setup = Join-Path $out "koyo-windows-x64-setup.exe"
        & $makensis "/DVERSION=$version" "/DICON=$icon" "/DEXE=$exe" "/DOUTFILE=$setup" "packaging\windows\koyo.nsi"
        if ($LASTEXITCODE -ne 0) { throw "makensis failed" }
    } else {
        Write-Warning "makensis.exe not found; skipping the installer. Install NSIS to build it."
    }
}

Copy-Item -LiteralPath "install.sh" -Destination $out -Force
Copy-Item -LiteralPath "install.ps1" -Destination $out -Force

Write-Host "==> Checksums"
$assets = Get-ChildItem -LiteralPath $out -File |
    Where-Object { $_.Name -notin @("SHA256SUMS", "release-notes.md") } |
    Sort-Object Name
$lines = foreach ($asset in $assets) {
    $hash = (Get-FileHash -LiteralPath $asset.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash *$($asset.Name)"
}
[IO.File]::WriteAllText((Join-Path $out "SHA256SUMS"), (($lines -join "`n") + "`n"))

Write-Host "==> Release notes"
$previous = git describe --tags --abbrev=0 "v$version^" 2>$null
if ($LASTEXITCODE -ne 0) { $previous = $null }
if ($previous) {
    $range = "$previous..v$version"
    $heading = "## Changes since $previous"
} else {
    $range = "v$version"
    $heading = "## Changes"
}
$changes = git log --no-merges --invert-grep --grep='^chore(release): bump version' --pretty=format:'- %s (`%h`)' $range 2>$null
if ($LASTEXITCODE -ne 0) { $changes = @() }
$body = @(
    $heading,
    "",
    ($changes -join "`n"),
    "",
    "",
    "## Installation",
    "",
    "Install with curl or PowerShell from README.md, or verify downloads against SHA256SUMS.",
    "These builds are unsigned; SmartScreen may warn."
) -join "`n"
[IO.File]::WriteAllText((Join-Path $out "release-notes.md"), $body + "`n")

Write-Host ""
Write-Host "Assets in ${out}:"
Get-ChildItem -LiteralPath $out | ForEach-Object { Write-Host "  $($_.Name)" }
Write-Host ""
Write-Host "Upload them at https://github.com/Daffadon/koyo/releases/new?tag=v$version"
