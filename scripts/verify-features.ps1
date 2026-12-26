$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
using System.Collections.Generic;
public class Cap2 {
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
  public delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  public static List<IntPtr> Find(string cls) {
    var list = new List<IntPtr>();
    EnumWindows((h, p) => {
      var sb = new StringBuilder(256);
      GetClassName(h, sb, 256);
      if (sb.ToString() == cls) list.Add(h);
      return true;
    }, IntPtr.Zero);
    return list;
  }
  public static RECT Rect(IntPtr h) { RECT r; GetWindowRect(h, out r); return r; }
}
"@

function Save-Shot([IntPtr]$h, [string]$path) {
  $r = [Cap2]::Rect($h)
  $w = $r.R - $r.L
  $ht = $r.B - $r.T
  if ($w -le 0 -or $ht -le 0) { return }
  $bmp = New-Object System.Drawing.Bitmap $w, $ht
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $hdc = $g.GetHdc()
  [Cap2]::PrintWindow($h, $hdc, 2) | Out-Null
  $g.ReleaseHdc($hdc)
  $g.Dispose()
  $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
  $bmp.Dispose()
}

$root = 'C:\Users\Benjie\.minimax\sessions\mvs_07c91e4bcf1b401e996e402ea59dcc73\workspace\winrust-taskbar'
$exe = Join-Path $root 'target\release\winrust-taskbar.exe'
Get-Process winrust-taskbar -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 700
$p = Start-Process -FilePath $exe -PassThru
Start-Sleep -Seconds 2
Write-Output "RUNNING=$(-not $p.HasExited) PID=$($p.Id)"

$bars = [Cap2]::Find('TaskbarRustWindow')
Write-Output "BARS=$($bars.Count)"
$bar = $bars[0]
$r = [Cap2]::Rect($bar)
Write-Output "BAR_RECT=($($r.L),$($r.T))-($($r.R),$($r.B))"
Save-Shot $bar (Join-Path $root 'shot-bar.png')
Write-Output "BAR_SHOT_OK"

$x = 300; $y = 24
$lp = [IntPtr](($y -shl 16) -bor $x)
[Cap2]::PostMessage($bar, 0x0200, [IntPtr]::Zero, $lp) | Out-Null
Start-Sleep -Milliseconds 1500
$prev = [Cap2]::Find('TaskbarRustPreview')
Write-Output "PREVIEWS=$($prev.Count)"
if ($prev.Count -gt 0) {
  Write-Output "PREVIEW_VISIBLE=$([Cap2]::IsWindowVisible($prev[0]))"
  Save-Shot $prev[0] (Join-Path $root 'shot-preview.png')
  Write-Output "PREVIEW_SHOT_OK"
}

$cx = $r.R - 60; $cy = 24
$lp2 = [IntPtr](($cy -shl 16) -bor $cx)
[Cap2]::PostMessage($bar, 0x0201, [IntPtr]::Zero, $lp2) | Out-Null
Start-Sleep -Milliseconds 900
$fly = [Cap2]::Find('TaskbarRustFlyout')
Write-Output "FLYOUTS=$($fly.Count)"
if ($fly.Count -gt 0) {
  Write-Output "FLYOUT_VISIBLE=$([Cap2]::IsWindowVisible($fly[0]))"
  Save-Shot $fly[0] (Join-Path $root 'shot-flyout.png')
  Write-Output "FLYOUT_SHOT_OK"
}
