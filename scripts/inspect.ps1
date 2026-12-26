$ErrorActionPreference = 'Stop'
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
using System.Collections.Generic;
public class R2 {
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
  public delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  public static List<string> Shell() {
    var list = new List<string>();
    EnumWindows((h, p) => {
      var sb = new StringBuilder(256);
      GetClassName(h, sb, 256);
      var cls = sb.ToString();
      if (cls.StartsWith("Shell_") && cls.Contains("TrayWnd")) {
        RECT r; GetWindowRect(h, out r);
        list.Add(string.Format("{0} visible={1} rect=({2},{3})-({4},{5})", cls, IsWindowVisible(h), r.L, r.T, r.R, r.B));
      }
      return true;
    }, IntPtr.Zero);
    return list;
  }
}
"@
[R2]::Shell() | ForEach-Object { Write-Output $_ }
