$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
using System.Collections.Generic;
public class ZH {
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
  public delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  public static List<IntPtr> Find(string cls) {
    var list = new List<IntPtr>();
    EnumWindows((h, p) => { var sb = new StringBuilder(256); GetClassName(h, sb, 256); if (sb.ToString() == cls) list.Add(h); return true; }, IntPtr.Zero);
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
$bar = [ZH]::Find('TaskbarRustWindow')[0]
$r = [ZH]::Rect($bar)
$hit = $false
foreach ($x in 1140, 1094, 1048, 1186) {
  $y = 24
  $lp = [IntPtr](($y -shl 16) -bor $x)
  [ZH]::PostMessage($bar, 0x0200, [IntPtr]::Zero, $lp) | Out-Null
  Start-Sleep -Milliseconds 1700
  $prev = [ZH]::Find('TaskbarRustPreview')
  if ($prev.Count -gt 0 -and [ZH]::IsWindowVisible($prev[0])) {
    $pr = [ZH]::Rect($prev[0])
    Write-Output "HOVER_X=$x PREVIEW_RECT=($($pr.L),$($pr.T))-($($pr.R),$($pr.B))"
    $x0 = [Math]::Max(0, $pr.L - 60); $x1 = [Math]::Min(1919, $pr.R + 60)
    $y0 = [Math]::Max(0, $pr.T - 40); $y1 = [Math]::Min(1031, $pr.B + 10)
    Save-Screen $x0 $y0 ($x1 - $x0) ($y1 - $y0) (Join-Path $root 'hover-preview.png')
    $hit = $true
    break
  }
}
Write-Output ("HOVER_OK=" + $hit)