# Install Koyo from the latest GitHub release on Windows.
#
#   powershell -ExecutionPolicy Bypass -c "irm https://raw.githubusercontent.com/Daffadon/koyo/main/install.ps1 | iex"
#
# The installer is per-user and does not require administrator rights.
# Pin a release with: $env:KOYO_VERSION = "v0.3.39"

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

    $Running = Get-Process -Name "koyo" -ErrorAction SilentlyContinue
    if ($Running) {
        Write-Host "Closing running Koyo..."
        $Running | ForEach-Object { [void]$_.CloseMainWindow() }
        $Deadline = (Get-Date).AddSeconds(5)
        while ((Get-Process -Name "koyo" -ErrorAction SilentlyContinue) -and ((Get-Date) -lt $Deadline)) {
            Start-Sleep -Milliseconds 200
        }
        Get-Process -Name "koyo" -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -eq 0 } | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 500
        if (Get-Process -Name "koyo" -ErrorAction SilentlyContinue) {
            throw "Close Koyo before installing the update."
        }
    }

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
    Write-Host "Windows builds are unsigned; SmartScreen may warn."

    $KoyoExe = Join-Path $InstallDir "koyo.exe"
    if (Test-Path -LiteralPath $KoyoExe) {
        try {
            $Desktop = [Environment]::GetFolderPath("Desktop")
            if ($Desktop) {
                $ShortcutPath = Join-Path $Desktop "Koyo.lnk"
                $Shell = New-Object -ComObject WScript.Shell
                $Shortcut = $Shell.CreateShortcut($ShortcutPath)
                $Shortcut.TargetPath = $KoyoExe
                $Shortcut.WorkingDirectory = $InstallDir
                $Shortcut.IconLocation = "$KoyoExe,0"
                $Shortcut.Description = "Koyo"
                $Shortcut.Save()
                Write-Host "Desktop shortcut: $ShortcutPath"
            }
        } catch {
            Write-Warning "Could not create the desktop shortcut: $($_.Exception.Message)"
        }

        Write-Host "Launching Koyo..."
        try {
            Start-Process -FilePath $KoyoExe -WorkingDirectory $InstallDir | Out-Null
        } catch {
            Write-Warning "Could not launch Koyo: $($_.Exception.Message)"
        }
    }
} finally {
    if (Test-Path -LiteralPath $Temp) {
        Remove-Item -LiteralPath $Temp -Recurse -Force -ErrorAction SilentlyContinue
    }
}
