$ErrorActionPreference='Stop'
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
using System.Collections.Generic;
public class WC {
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
  public delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] public static extern bool EnumChildWindows(IntPtr h, EnumProc cb, IntPtr p);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern int GetWindowLong(IntPtr h, int idx);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int attr, out int val, int size);
  public static List<string> List() {
    var list = new List<string>();
    EnumWindows((h, p) => {
      if (!IsWindowVisible(h)) return true;
      var t = new StringBuilder(256); GetWindowText(h, t, 256);
      if (t.Length == 0) return true;
      var c = new StringBuilder(256); GetClassName(h, c, 256);
      uint pid; GetWindowThreadProcessId(h, out pid);
      int cloaked = 0; DwmGetWindowAttribute(h, 14, out cloaked, 4);
      int ex = GetWindowLong(h, -20);
      var kids = new List<string>();
      EnumChildWindows(h, (k, q) => {
        uint kp; GetWindowThreadProcessId(k, out kp);
        if (kp != pid) {
          var kc = new StringBuilder(128); GetClassName(k, kc, 128);
          string kexe = "";
          try { kexe = System.Diagnostics.Process.GetProcessById((int)kp).MainModule.FileName; } catch {}
          kids.Add(kp + ":" + kc + ":" + kexe);
        }
        return true;
      }, IntPtr.Zero);
      list.Add("title=[" + t + "] class=[" + c + "] pid=" + pid + " cloaked=" + cloaked + " exstyle=0x" + ex.ToString("X") + " children=[" + string.Join(" | ", kids) + "]");
      return true;
    }, IntPtr.Zero);
    return list;
  }
}
"@
[WC]::List() | ForEach-Object { Write-Output $_ }