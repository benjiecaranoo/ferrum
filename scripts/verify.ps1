$ErrorActionPreference = 'Stop'
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
using System.Collections.Generic;
public class WinEnum {
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc cb, IntPtr p);
  public delegate bool EnumWindowsProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  public static List<string> Find(string cls) {
    var outp = new List<string>();
    EnumWindows((h, p) => {
      var sb = new StringBuilder(256);
      GetClassName(h, sb, 256);
      if (sb.ToString() == cls) {
        RECT r; GetWindowRect(h, out r);
        outp.Add(string.Format("hwnd={0} visible={1} rect=({2},{3})-({4},{5})", h, IsWindowVisible(h), r.L, r.T, r.R, r.B));
      }
      return true;
    }, IntPtr.Zero);
    return outp;
  }
}
"@
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\release\winrust-taskbar.exe'
if (-not (Test-Path $exe)) {
  $exe = Join-Path $root 'target\x86_64-pc-windows-gnu\release\winrust-taskbar.exe'
}
if (-not (Test-Path $exe)) { throw "Build first: cargo build --release ($exe not found)" }

$p = Start-Process -FilePath $exe -PassThru
Start-Sleep -Seconds 3
Write-Output "PROCESS_ID=$($p.Id) RUNNING=$(-not $p.HasExited)"
[WinEnum]::Find('TaskbarRustWindow') | ForEach-Object { Write-Output "WINDOW: $_" }

$screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$cropH = [Math]::Min(140, $screen.Height)
$rect = New-Object System.Drawing.Rectangle 0, ($screen.Height - $cropH), $screen.Width, $cropH
$bmp = New-Object System.Drawing.Bitmap $rect.Width, $rect.Height
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($rect.Location, [System.Drawing.Point]::Empty, $rect.Size)
$out = Join-Path $root 'screenshot-taskbar.png'
$bmp.Save($out, [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose()
Write-Output "SCREENSHOT=$out"
