$ErrorActionPreference='Stop'
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
using System.Collections.Generic;
public class WE {
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
  public delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr GetWindow(IntPtr h, uint cmd);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);
  [DllImport("user32.dll", EntryPoint="GetClassLongPtrW")] public static extern IntPtr GetClassLongPtr(IntPtr h, int idx);
  public static List<string> List() {
    var list = new List<string>();
    EnumWindows((h, p) => {
      if (!IsWindowVisible(h)) return true;
      if (GetWindow(h, 4) != IntPtr.Zero) return true;
      var t = new StringBuilder(256); GetWindowText(h, t, 256);
      if (t.Length == 0) return true;
      var c = new StringBuilder(256); GetClassName(h, c, 256);
      uint pid; GetWindowThreadProcessId(h, out pid);
      string exe = "";
      try { exe = System.Diagnostics.Process.GetProcessById((int)pid).MainModule.FileName; } catch {}
      IntPtr ic = SendMessage(h, 0x7F, (IntPtr)1, IntPtr.Zero);
      IntPtr ic2 = SendMessage(h, 0x7F, (IntPtr)0, IntPtr.Zero);
      IntPtr cl = GetClassLongPtr(h, -34);
      list.Add("title=[" + t + "] class=[" + c + "] pid=" + pid + " icon_big=" + (ic != IntPtr.Zero) + " icon_small=" + (ic2 != IntPtr.Zero) + " class_icon=" + (cl != IntPtr.Zero) + " exe=" + exe);
      return true;
    }, IntPtr.Zero);
    return list;
  }
}
"@
[WE]::List() | ForEach-Object { Write-Output $_ }