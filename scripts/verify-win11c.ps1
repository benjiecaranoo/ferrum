$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
using System.Collections.Generic;
public class W6 {
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
  public delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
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
function Save-Screen([int]$x, [int]$y, [int]$w, [int]$h, [string]$path) {
  $bmp = New-Object System.Drawing.Bitmap $w, $h
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen((New-Object System.Drawing.Point $x, $y), [System.Drawing.Point]::Empty, (New-Object System.Drawing.Size $w, $h))
  $g.Dispose()
  $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
  $bmp.Dispose()
}
$root = 'C:\Users\Benjie\.minimax\sessions\mvs_07c91e4bcf1b401e996e402ea59dcc73\workspace\winrust-taskbar'
$exe = Join-Path $root 'target\release\winrust-taskbar.exe'
Get-Process winrust-taskbar -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 700
$p = Start-Process -FilePath $exe -PassThru
Start-Sleep -Seconds 4
$bar = [W6]::Find('TaskbarRustWindow')[0]
$r = [W6]::Rect($bar)
$screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds

# Hover the Chrome app button (running app) to raise the preview.
$x = 1062; $y = 24
$lp = [IntPtr](($y -shl 16) -bor $x)
[W6]::PostMessage($bar, 0x0200, [IntPtr]::Zero, $lp) | Out-Null
Start-Sleep -Milliseconds 1600
$prev = [W6]::Find('TaskbarRustPreview')
if ($prev.Count -gt 0) {
  $pr = [W6]::Rect($prev[0])
  Write-Output "PREVIEW_RECT=($($pr.L),$($pr.T))-($($pr.R),$($pr.B)) VISIBLE=$([W6]::IsWindowVisible($prev[0]))"
  Save-Screen $pr.L $pr.T ($pr.R-$pr.L) ($pr.B-$pr.T) (Join-Path $root 'win11-preview.png')
}
Save-Screen 0 ($screen.Height - 52) $screen.Width 52 (Join-Path $root 'win11-bar.png')

# Click the clock for the calendar flyout.
$cx = $r.R - 40; $cy = 24
$lp2 = [IntPtr](($cy -shl 16) -bor $cx)
[W6]::PostMessage($bar, 0x0201, [IntPtr]::Zero, $lp2) | Out-Null
Start-Sleep -Milliseconds 900
$fly = [W6]::Find('TaskbarRustFlyout')
if ($fly.Count -gt 0) {
  $fr = [W6]::Rect($fly[0])
  Write-Output "FLYOUT_RECT=($($fr.L),$($fr.T))-($($fr.R),$($fr.B)) VISIBLE=$([W6]::IsWindowVisible($fly[0]))"
  Save-Screen $fr.L $fr.T ($fr.R-$fr.L) ($fr.B-$fr.T) (Join-Path $root 'win11-flyout.png')
}
Write-Output 'DONE'
