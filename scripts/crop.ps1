param([int]$x, [int]$w, [int]$z, [string]$out)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
using System.Collections.Generic;
public class Z3 {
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
$bar = [Z3]::Find('TaskbarRustWindow')[0]
$r = [Z3]::Rect($bar)
$h = $r.B - $r.T
$bmp = New-Object System.Drawing.Bitmap $w, $h
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen((New-Object System.Drawing.Point ($r.L + $x), $r.T), [System.Drawing.Point]::Empty, (New-Object System.Drawing.Size $w, $h))
$g.Dispose()
$zoom = New-Object System.Drawing.Bitmap ($w*$z), ($h*$z)
$g2 = [System.Drawing.Graphics]::FromImage($zoom)
$g2.InterpolationMode = 'NearestNeighbor'
$g2.PixelOffsetMode = 'Half'
$g2.DrawImage($bmp, (New-Object System.Drawing.Rectangle 0,0,($w*$z),($h*$z)), (New-Object System.Drawing.Rectangle 0,0,$w,$h), 'Pixel')
$g2.Dispose()
$zoom.Save($out, [System.Drawing.Imaging.ImageFormat]::Png)
$zoom.Dispose(); $bmp.Dispose()
Write-Output "OK $out"
