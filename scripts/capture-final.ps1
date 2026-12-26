$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
using System.Collections.Generic;
public class Z2 {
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
$bar = [Z2]::Find('TaskbarRustWindow')[0]
$r = [Z2]::Rect($bar)
$screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
# Hover the Chrome app button so a live preview appears.
$x = 1105; $y = 24
$lp = [IntPtr](($y -shl 16) -bor $x)
[Z2]::PostMessage($bar, 0x0200, [IntPtr]::Zero, $lp) | Out-Null
Start-Sleep -Milliseconds 1700
$prev = [Z2]::Find('TaskbarRustPreview')
if ($prev.Count -gt 0) {
  $pr = [Z2]::Rect($prev[0])
  Write-Output "PREVIEW_RECT=($($pr.L),$($pr.T))-($($pr.R),$($pr.B)) VISIBLE=$([Z2]::IsWindowVisible($prev[0]))"
  if ([Z2]::IsWindowVisible($prev[0])) {
    Save-Screen $pr.L $pr.T ($pr.R-$pr.L) ($pr.B-$pr.T) (Join-Path $root 'win11-preview.png')
    Write-Output 'PREVIEW_SHOT_OK'
  }
}
Save-Screen 0 ($screen.Height - 52) $screen.Width 52 (Join-Path $root 'win11-bar.png')
Write-Output 'DONE'
