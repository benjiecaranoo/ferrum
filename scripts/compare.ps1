$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
using System.Collections.Generic;
public class W5 {
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
  public delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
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
$bar = [W5]::Find('TaskbarRustWindow')[0]
$r = [W5]::Rect($bar)
$screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
Save-Screen 0 ($screen.Height - 52) $screen.Width 52 (Join-Path $root 'cmp-nohover.png')
Write-Output 'A_CAPTURED'
$x = 1020; $y = 24
$lp = [IntPtr](($y -shl 16) -bor $x)
[W5]::PostMessage($bar, 0x0200, [IntPtr]::Zero, $lp) | Out-Null
Start-Sleep -Milliseconds 1600
Save-Screen 0 ($screen.Height - 52) $screen.Width 52 (Join-Path $root 'cmp-hover.png')
Write-Output 'B_CAPTURED'
Write-Output ("ALIVE=" + (-not $p.HasExited))
