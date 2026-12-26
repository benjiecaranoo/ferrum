$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
using System.Collections.Generic;
public class Z1 {
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
  public delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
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
function Save-Zoom([int]$x, [int]$y, [int]$w, [int]$h, [int]$z, [string]$path) {
  $bmp = New-Object System.Drawing.Bitmap $w, $h
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen((New-Object System.Drawing.Point $x, $y), [System.Drawing.Point]::Empty, (New-Object System.Drawing.Size $w, $h))
  $g.Dispose()
  $zoom = New-Object System.Drawing.Bitmap ($w*$z), ($h*$z)
  $g2 = [System.Drawing.Graphics]::FromImage($zoom)
  $g2.InterpolationMode = 'NearestNeighbor'
  $g2.PixelOffsetMode = 'Half'
  $g2.DrawImage($bmp, (New-Object System.Drawing.Rectangle 0,0,($w*$z),($h*$z)), (New-Object System.Drawing.Rectangle 0,0,$w,$h), 'Pixel')
  $g2.Dispose()
  $zoom.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
  $zoom.Dispose(); $bmp.Dispose()
}
$root = 'C:\Users\Benjie\.minimax\sessions\mvs_07c91e4bcf1b401e996e402ea59dcc73\workspace\winrust-taskbar'
$bar = [Z1]::Find('TaskbarRustWindow')[0]
$r = [Z1]::Rect($bar)
Write-Output "BAR_RECT=($($r.L),$($r.T))-($($r.R),$($r.B))"
Save-Zoom 830 ($r.T) 320 ($r.B-$r.T) 3 (Join-Path $root 'zoom-group.png')
Save-Zoom 1620 ($r.T) 300 ($r.B-$r.T) 3 (Join-Path $root 'zoom-tray.png')
Save-Zoom 0 ($r.T) 120 ($r.B-$r.T) 3 (Join-Path $root 'zoom-left.png')
Write-Output 'ZOOMS_OK'
