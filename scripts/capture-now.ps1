
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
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
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  public static List<IntPtr> Find(string cls) {
    var list = new List<IntPtr>();
    EnumWindows((h, p) => { var sb = new StringBuilder(256); GetClassName(h, sb, 256); if (sb.ToString() == cls) list.Add(h); return true; }, IntPtr.Zero);
    return list;
  }
  public static RECT Rect(IntPtr h) { RECT r; GetWindowRect(h, out r); return r; }
}
"@
$root = 'C:\Users\Benjie\.minimax\sessions\mvs_07c91e4bcf1b401e996e402ea59dcc73\workspace\winrust-taskbar'
$bar = [Z2]::Find('TaskbarRustWindow')[0]
$r = [Z2]::Rect($bar)
Write-Output "BAR_RECT=($($r.L),$($r.T))-($($r.R),$($r.B))"
$w = $r.R - $r.L; $h = $r.B - $r.T
$bmp = New-Object System.Drawing.Bitmap $w, $h
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen((New-Object System.Drawing.Point $r.L, $r.T), [System.Drawing.Point]::Empty, (New-Object System.Drawing.Size $w, $h))
$g.Dispose()
$bmp.Save((Join-Path $root 'now-bar.png'), [System.Drawing.Imaging.ImageFormat]::Png)
# 3x zoom of center icon group
$cw = 520; $cx = [int](($w - $cw) / 2)
$crop = $bmp.Clone((New-Object System.Drawing.Rectangle $cx, 0, $cw, $h), $bmp.PixelFormat)
$zoom = New-Object System.Drawing.Bitmap ($cw*3), ($h*3)
$g2 = [System.Drawing.Graphics]::FromImage($zoom)
$g2.InterpolationMode = 'NearestNeighbor'
$g2.PixelOffsetMode = 'Half'
$g2.DrawImage($crop, (New-Object System.Drawing.Rectangle 0,0,($cw*3),($h*3)), (New-Object System.Drawing.Rectangle 0,0,$cw,$h), 'Pixel')
$g2.Dispose()
$zoom.Save((Join-Path $root 'now-zoom.png'), [System.Drawing.Imaging.ImageFormat]::Png)
$zoom.Dispose(); $crop.Dispose(); $bmp.Dispose()
Write-Output 'CAPTURED'
