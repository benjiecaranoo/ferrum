$ErrorActionPreference = 'Stop'
$dir = Join-Path $env:APPDATA 'winrust-taskbar'
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$notepad = Join-Path $env:WINDIR 'System32\notepad.exe'
$explorer = Join-Path $env:WINDIR 'explorer.exe'
$lines = @("Notepad|$notepad", "File Explorer|$explorer")
Set-Content -Path (Join-Path $dir 'pins.txt') -Value ($lines -join [Environment]::NewLine) -Encoding UTF8
Set-Content -Path (Join-Path $dir 'settings.txt') -Value 'dnd=0' -Encoding UTF8
Write-Output "PINS_FILE:"
Get-Content (Join-Path $dir 'pins.txt')
Write-Output "DIR=$dir"
