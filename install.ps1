# Install Koyo from the latest GitHub release on Windows.
#
#   powershell -ExecutionPolicy Bypass -c "irm https://raw.githubusercontent.com/Daffadon/koyo/main/install.ps1 | iex"
#
# The installer is per-user and does not require administrator rights.
# Pin a release with: $env:KOYO_VERSION = "v0.3.28"

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$Version = $env:KOYO_VERSION
if (-not $Version -or $Version -eq "latest") {
    $Version = "latest"
} elseif ($Version -notmatch "^v") {
    $Version = "v$Version"
}

$Arch = $env:PROCESSOR_ARCHITECTURE
if ($env:PROCESSOR_ARCHITEW6432) { $Arch = $env:PROCESSOR_ARCHITEW6432 }
if ($Arch -ne "AMD64") {
    throw "Koyo ships a Windows x64 build. This machine reports $Arch."
}

if ($Version -eq "latest") {
    $ReleaseUrl = "https://github.com/Daffadon/koyo/releases/latest/download"
} else {
    $ReleaseUrl = "https://github.com/Daffadon/koyo/releases/download/$Version"
}

$Asset = "koyo-windows-x64-setup.exe"
$Temp = Join-Path ([IO.Path]::GetTempPath()) ("koyo-install-" + [Guid]::NewGuid().ToString("N"))
$Setup = Join-Path $Temp $Asset
$Sums = Join-Path $Temp "SHA256SUMS"
New-Item -ItemType Directory -Path $Temp -Force | Out-Null

try {
    Write-Host "Downloading Koyo $Version for Windows x64..."
    Invoke-WebRequest -UseBasicParsing -Uri "$ReleaseUrl/$Asset" -OutFile $Setup
    Invoke-WebRequest -UseBasicParsing -Uri "$ReleaseUrl/SHA256SUMS" -OutFile $Sums

    $Line = Get-Content -LiteralPath $Sums |
        Where-Object { $_ -match ("(?:\s|\*)" + [regex]::Escape($Asset) + "$") } |
        Select-Object -First 1
    if (-not $Line) { throw "$Asset is not listed in SHA256SUMS." }

    $Expected = ($Line -split "\s+")[0].ToLowerInvariant()
    $Actual = (Get-FileHash -LiteralPath $Setup -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($Actual -ne $Expected) { throw "Checksum mismatch for $Asset." }

    Unblock-File -LiteralPath $Setup

    Write-Host "Installing Koyo..."
    $Process = Start-Process -FilePath $Setup -ArgumentList "/S" -Wait -PassThru
    if ($Process.ExitCode -ne 0) {
        throw "The Koyo installer exited with code $($Process.ExitCode)."
    }

    $InstallDir = $null
    $Key = Get-ItemProperty -Path "HKCU:\Software\Koyo" -Name "InstallDir" -ErrorAction SilentlyContinue
    if ($Key) { $InstallDir = $Key.InstallDir }
    if (-not $InstallDir) {
        $InstallDir = Join-Path $env:LOCALAPPDATA "Programs\Koyo"
    }

    Write-Host "Installed Koyo to $InstallDir"
    Write-Host "Launch it from the Start Menu or run $(Join-Path $InstallDir 'koyo.exe')"
    Write-Host "Windows builds are unsigned; SmartScreen may warn."
} finally {
    if (Test-Path -LiteralPath $Temp) {
        Remove-Item -LiteralPath $Temp -Recurse -Force -ErrorAction SilentlyContinue
    }
}
