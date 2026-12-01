# powershell -File handles.ps1 [-ProcessId <pid>] : what kinds of handles a process holds, and
# how many of each (the build under test when no id is given). Run before and after a
# stretch of use: the kind that has grown is what is not being closed.
# Reads only: it asks Windows for the table of handles and, for each of the process's, what
# kind of object it is (through a copy of the handle, closed at once).
param([int]$ProcessId = 0)
if ($ProcessId -eq 0) {
  $p = Get-Process gachi -ErrorAction SilentlyContinue | Where-Object { $_.Path -like '*\target\release\gachi.exe' } | Select-Object -First 1
  if (-not $p) { Write-Output 'no build under test is running'; exit 1 }
  $ProcessId = $p.Id
}
Add-Type @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
public static class HandleKinds {
  [DllImport("ntdll.dll")] static extern int NtQuerySystemInformation(int cls, IntPtr buf, int len, out int ret);
  [DllImport("ntdll.dll")] static extern int NtQueryObject(IntPtr h, int cls, IntPtr buf, int len, out int ret);
  [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
  [DllImport("kernel32.dll")] static extern bool DuplicateHandle(IntPtr srcProc, IntPtr src, IntPtr dstProc, out IntPtr dst, uint access, bool inherit, uint options);
  [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  [DllImport("kernel32.dll")] static extern uint GetFileType(IntPtr h);

  public static Dictionary<string, int> Of(int pid) {
    var counts = new Dictionary<string, int>();
    int len = 1 << 22, ret;
    IntPtr buf = Marshal.AllocHGlobal(len);
    // 64 = SystemExtendedHandleInformation; grown until the table fits
    while (NtQuerySystemInformation(64, buf, len, out ret) == unchecked((int)0xC0000004)) {
      Marshal.FreeHGlobal(buf); len = Math.Max(len * 2, ret + 65536); buf = Marshal.AllocHGlobal(len);
    }
    long n = Marshal.ReadIntPtr(buf).ToInt64();
    int entry = 16 + 3 * IntPtr.Size;                 // SYSTEM_HANDLE_TABLE_ENTRY_INFO_EX on 64 bit: 40 bytes
    IntPtr proc = OpenProcess(0x0040, false, pid);    // PROCESS_DUP_HANDLE
    var names = new Dictionary<int, string>();
    IntPtr info = Marshal.AllocHGlobal(4096);
    for (long i = 0; i < n; i++) {
      IntPtr e = new IntPtr(buf.ToInt64() + 2 * IntPtr.Size + i * entry);
      long owner = Marshal.ReadIntPtr(e, IntPtr.Size).ToInt64();
      if (owner != pid) continue;
      IntPtr value = Marshal.ReadIntPtr(e, 2 * IntPtr.Size);
      int type = (ushort)Marshal.ReadInt16(e, 3 * IntPtr.Size + 4 + 2);
      string name;
      if (!names.TryGetValue(type, out name)) {
        name = "type " + type;
        IntPtr copy;
        if (proc != IntPtr.Zero && DuplicateHandle(proc, value, GetCurrentProcess(), out copy, 0, false, 2)) {
          int got;
          if (NtQueryObject(copy, 2, info, 4096, out got) == 0) {   // 2 = ObjectTypeInformation: a UNICODE_STRING first
            int chars = Marshal.ReadInt16(info) / 2;
            name = Marshal.PtrToStringUni(Marshal.ReadIntPtr(info, IntPtr.Size), chars);
          }
          CloseHandle(copy);
        }
        names[type] = name;
      }
      string kind = name;
      if (name == "File") {
        // which sort of file: one on a disk, a console or device, or a pipe or socket
        // (Windows calls a socket a pipe here)
        IntPtr copy;
        if (proc != IntPtr.Zero && DuplicateHandle(proc, value, GetCurrentProcess(), out copy, 0, false, 2)) {
          uint t = GetFileType(copy);
          kind = t == 1 ? "File(disk)" : t == 2 ? "File(device)" : t == 3 ? "File(pipe/socket)" : "File(other)";
          if (t == 0) {
            // neither: named, to tell which device it is (never asked of a pipe, which may not answer)
            int got;
            if (NtQueryObject(copy, 1, info, 4096, out got) == 0) {   // 1 = ObjectNameInformation
              int chars = Marshal.ReadInt16(info) / 2;
              if (chars > 0) kind = "File:" + Marshal.PtrToStringUni(Marshal.ReadIntPtr(info, IntPtr.Size), chars).Replace(' ', '_');
            }
          }
          CloseHandle(copy);
        }
      }
      int c; counts.TryGetValue(kind, out c); counts[kind] = c + 1;
    }
    Marshal.FreeHGlobal(info); Marshal.FreeHGlobal(buf);
    if (proc != IntPtr.Zero) CloseHandle(proc);
    return counts;
  }
}
"@
$kinds = [HandleKinds]::Of($ProcessId)
($kinds.GetEnumerator() | Sort-Object Name | ForEach-Object { '{0}={1}' -f $_.Key, $_.Value }) -join ' '
