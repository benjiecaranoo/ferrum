$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Drawing
$bmp = New-Object System.Drawing.Bitmap (Join-Path (Split-Path -Parent $PSScriptRoot) 'now-bar.png')
$cols = New-Object 'bool[]' $bmp.Width
for ($x = 0; $x -lt $bmp.Width; $x++) {
  $hit = $false
  for ($y = 8; $y -lt 40; $y++) {
    $p = $bmp.GetPixel($x, $y)
    if (($p.R + $p.G + $p.B) -gt 330) { $hit = $true; break }
  }
  $cols[$x] = $hit
}
$runs = @()
$start = -1
for ($x = 0; $x -lt $bmp.Width; $x++) {
  if ($cols[$x] -and $start -lt 0) { $start = $x }
  elseif ((-not $cols[$x]) -and $start -ge 0) {
    if (($x - $start) -ge 2) { $runs += ("$start-$($x-1)") }
    $start = -1
  }
}
$bmp.Dispose()
Write-Output ($runs -join ' ')