param(
    [switch]$Rollback,
    [switch]$ReclaimRam,
    [switch]$InstallShell
)

$installDir = "$env:LOCALAPPDATA\Programs\winrust-taskbar"
$exe = "$installDir\winrust-taskbar.exe"

if ($Rollback) {
    if (Test-Path $exe) {
        Start-Process -FilePath $exe -ArgumentList "--rollback-shell" -Wait
    }
    Remove-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "winrust-taskbar" -ErrorAction SilentlyContinue
    Stop-Process -Name winrust-taskbar -Force -ErrorAction SilentlyContinue
    Write-Host "Rolled back to default Windows shell."
    exit 0
}

if ($ReclaimRam) {
    if (Test-Path $exe) {
        Start-Process -FilePath $exe -ArgumentList "--reclaim-ram" -Wait
    }
    Write-Host "Stopped idle Windows XAML hosts."
    exit 0
}

New-Item -ItemType Directory -Path $installDir -Force | Out-Null
Stop-Process -Name winrust-taskbar -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300

foreach ($bin in @("winrust-taskbar.exe", "winrust-explorer.exe", "winrust-taskmgr.exe", "winrust-cleaner.exe")) {
    $src = Join-Path $PSScriptRoot "..\target\release\$bin"
    if (Test-Path $src) {
        Copy-Item -Path $src -Destination (Join-Path $installDir $bin) -Force
    }
}

Set-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "winrust-taskbar" -Value "`"$exe`""

if ($InstallShell) {
    Start-Process -FilePath $exe -ArgumentList "--install-shell" -Wait
}

Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{CommandLine="`"$exe`""} | Out-Null
Write-Host "Installed and launched WinRust suite in $installDir"
