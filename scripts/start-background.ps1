# Starts a GUI app without taking the owner's foreground window (ship step, rule `rust`).
# Start-Process activates the new window; CreateProcess with STARTUPINFO.wShowWindow = SW_SHOWNOACTIVATE (4)
# does not. Use 7 (SW_SHOWMINNOACTIVE) to start minimized. Prints whether focus moved to the new process
# (stole_focus) and whether the user typed or clicked since the start (input_since_start): with input, a
# moved focus may be the user's own click on the new window; without input, the start took it.
# The app gets the user's own environment (CreateEnvironmentBlock, as Explorer starts apps), not the
# caller's: an agent's shell carries NO_COLOR, session markers and tokens that would reach the app
# and every terminal and CLI it opens.
# The app outlives the caller: an agent's runner puts its shell into a job that ends every process in it.
# The app breaks away from that job; where the job forbids it, WMI starts it from a service outside.
# Prints in_job, which is False unless the app would still end with the caller.
param([Parameter(Mandatory)][string]$Exe, [int]$Show = 4)
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class BgStart {
  [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)]
  public struct SI { public int cb; public string r; public string d; public string t; public int x,y,xs,ys,xc,yc,fa,flags; public short show; public short r2; public IntPtr r3,i,o,e; }
  [StructLayout(LayoutKind.Sequential)]
  public struct PI { public IntPtr hp, ht; public int pid, tid; }
  const int TOKEN_QUERY = 0x0008, TOKEN_DUPLICATE = 0x0002;
  const int CREATE_SUSPENDED = 0x0004, CREATE_UNICODE_ENVIRONMENT = 0x0400, CREATE_BREAKAWAY_FROM_JOB = 0x01000000;
  const int ERROR_ACCESS_DENIED = 5, PROCESS_QUERY_LIMITED_INFORMATION = 0x1000;
  [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
  public static extern bool CreateProcessW(string app, string cmd, IntPtr pa, IntPtr ta, bool inherit, int flags, IntPtr env, string dir, ref SI si, out PI pi);
  [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  [DllImport("kernel32.dll", SetLastError=true)] static extern bool IsProcessInJob(IntPtr process, IntPtr job, out bool inJob);
  [DllImport("kernel32.dll", SetLastError=true)] static extern IntPtr OpenProcess(int access, bool inherit, int pid);
  [DllImport("kernel32.dll", SetLastError=true)] static extern uint ResumeThread(IntPtr thread);
  [DllImport("kernel32.dll", SetLastError=true)] static extern bool TerminateProcess(IntPtr process, uint code);
  [DllImport("advapi32.dll", SetLastError=true)] static extern bool OpenProcessToken(IntPtr process, int access, out IntPtr token);
  [DllImport("userenv.dll", SetLastError=true)] static extern bool CreateEnvironmentBlock(out IntPtr env, IntPtr token, bool inherit);
  [DllImport("userenv.dll")] static extern bool DestroyEnvironmentBlock(IntPtr env);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern int GetWindowThreadProcessId(IntPtr h, out int pid);
  static bool InJob(IntPtr process) {
    bool inJob;
    if (!IsProcessInJob(process, IntPtr.Zero, out inJob)) throw new System.ComponentModel.Win32Exception();
    return inJob;
  }
  public static bool InJob(int pid) {
    IntPtr process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid);
    if (process == IntPtr.Zero) throw new System.ComponentModel.Win32Exception();
    try { return InJob(process); } finally { CloseHandle(process); }
  }
  static IntPtr UserEnvironmentBlock() {
    IntPtr token, env;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, out token)) throw new System.ComponentModel.Win32Exception();
    try {
      if (!CreateEnvironmentBlock(out env, token, false)) throw new System.ComponentModel.Win32Exception();
    } finally { CloseHandle(token); }
    return env;
  }
  // The block is NAME=value strings, each ended by a zero, and an empty one at the end.
  public static string[] UserEnvironment() {
    IntPtr env = UserEnvironmentBlock();
    try {
      var variables = new System.Collections.Generic.List<string>();
      for (IntPtr at = env; ; ) {
        string variable = Marshal.PtrToStringUni(at);
        if (variable.Length == 0) return variables.ToArray();
        variables.Add(variable);
        at = IntPtr.Add(at, (variable.Length + 1) * 2);
      }
    } finally { DestroyEnvironmentBlock(env); }
  }
  // The new process's id, or 0 when it cannot leave the caller's job.
  public static int StartOutsideTheJob(string exe, string dir, short show) {
    IntPtr env = UserEnvironmentBlock();
    try {
      var si = new SI(); si.cb = Marshal.SizeOf(si); si.flags = 1; si.show = show;
      PI pi;
      int flags = CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | CREATE_BREAKAWAY_FROM_JOB;
      if (!CreateProcessW(exe, "\"" + exe + "\"", IntPtr.Zero, IntPtr.Zero, false, flags, env, dir, ref si, out pi)) {
        int error = Marshal.GetLastWin32Error();
        if (error == ERROR_ACCESS_DENIED) return 0;
        throw new System.ComponentModel.Win32Exception(error);
      }
      try {
        bool resumed = false;
        try {
          // It has run nothing yet. An outer job of a chain may still hold it.
          if (InJob(pi.hp)) return 0;
          if (ResumeThread(pi.ht) == uint.MaxValue) throw new System.ComponentModel.Win32Exception();
          resumed = true;
          return pi.pid;
        } finally {
          if (!resumed && !TerminateProcess(pi.hp, 1)) throw new System.ComponentModel.Win32Exception();
        }
      } finally {
        CloseHandle(pi.ht);
        CloseHandle(pi.hp);
      }
    } finally { DestroyEnvironmentBlock(env); }
  }
  public static int ForegroundPid() { int p; GetWindowThreadProcessId(GetForegroundWindow(), out p); return p; }
  [StructLayout(LayoutKind.Sequential)]
  struct LastInput { public uint cb; public uint tick; }
  [DllImport("user32.dll")] static extern bool GetLastInputInfo(ref LastInput info);
  [DllImport("kernel32.dll")] public static extern uint GetTickCount();
  // True when the last keyboard or mouse input is not older than `tick` (a GetTickCount value).
  public static bool InputSince(uint tick) {
    var info = new LastInput(); info.cb = (uint)Marshal.SizeOf(info);
    return GetLastInputInfo(ref info) && unchecked((int)(info.tick - tick)) >= 0;
  }
}
"@
$full = (Resolve-Path $Exe).Path
$before = [BgStart]::ForegroundPid()
$tick = [BgStart]::GetTickCount()
$started = [BgStart]::StartOutsideTheJob($full, (Split-Path $full), [int16]$Show)
if ($started -eq 0) {
    $startup = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{
        ShowWindow = [uint16]$Show; EnvironmentVariables = [BgStart]::UserEnvironment()
    }
    $created = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
        CommandLine = "`"$full`""; CurrentDirectory = (Split-Path $full); ProcessStartupInformation = $startup
    }
    if ($created.ReturnValue -ne 0) { throw "Win32_Process.Create failed with $($created.ReturnValue)" }
    $started = [int]$created.ProcessId
}
$path = (Get-Process -Id $started).Path
if ($path -ne $full) { throw "process $started runs $path, not $full" }
$inJob = [BgStart]::InJob($started)
Start-Sleep 4
$after = [BgStart]::ForegroundPid()
$typed = [BgStart]::InputSince($tick)
"started=$started in_job=$inJob foreground_before=$before foreground_after=$after stole_focus=$($after -eq $started) input_since_start=$typed"
