$ErrorActionPreference='Stop'
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class CUR {
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
  [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  public static int[] Get() { POINT p; GetCursorPos(out p); return new int[] { p.X, p.Y }; }
  public static void Set(int x, int y) { SetCursorPos(x, y); }
}
"@
$old = [CUR]::Get()
[CUR]::Set(1754, 1056)
Start-Sleep -Milliseconds 700
Write-Output "MOVED from $($old[0]),$($old[1])"
$scriptBlock = { param($x,$w,$z,$out) & 'C:\Users\Benjie\.minimax\sessions\mvs_07c91e4bcf1b401e996e402ea59dcc73\workspace\winrust-taskbar\scripts\crop.ps1' -x $x -w $w -z $z -out $out }
& $scriptBlock 1660 260 4 'C:\Users\Benjie\.minimax\sessions\mvs_07c91e4bcf1b401e996e402ea59dcc73\workspace\winrust-taskbar\crop-tray-hover.png'
[CUR]::Set($old[0], $old[1])
Write-Output 'RESTORED'