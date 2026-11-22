<#
.SYNOPSIS
  Measures the native pair (flashrail.exe, the supervisor, and the flashrail-app.exe it starts):
  exe sizes, cold start, the quit body, idle cycles hidden and shown, private memory, summons.

.DESCRIPTION
  Every figure is read from the processes themselves, never from a total of working sets:

  - Cycles come from QueryProcessCycleTime and QueryThreadCycleTime, as a share of one core whose
    rate is measured by spinning a thread for 200 ms. GetProcessTimes moves in 15.6 ms ticks, so
    an idle process reads 0 or a whole tick.
  - Memory is each process's private working set (PROCESS_MEMORY_COUNTERS_EX2), with its commit
    beside it. A working set counts shared pages once per process, so a sum of them overstates a
    tree; private pages belong to one process, so their sum is the tree's.
  - The tree is found from the supervisor's pid by ParentProcessId, each process confirmed by its
    image path.
  - Context switches per thread come from the thread performance counters.

  Every run starts with the meter's own checks: a spinning thread reads about one core and its
  process at least that, a sleeping thread about none, 64 MB touched moves the private working set
  by about 64 MB, and a child of this shell is found in its tree. A meter that cannot tell those
  apart fails before measuring anything.

  The pair runs under its own test instance, with its data folder under target\tmp, seeded with an
  preferences file that names one empty folder as the file index's root (so no first-run welcome
  shows the window, and no file of the person's wakes a watch at rest). Nothing here presses a key or
  touches another Flashrail: summons are second launches of flashrail.exe, which the supervisor
  forwards, and a running sill.exe (v0.4.8) is only read, with -Baseline, never driven.

  The quit loop starts the pair hidden each time and ends it two ways in turn: `--quit` (the body
  read from the supervisor's log, from the app's Quitting mark to its decision on the app's exit)
  and the supervisor ended under it (the app's own end after its pipe breaks, from the kill to the
  app's exit). Each start also gives a cold start: from this script starting the supervisor to the
  app's "ready" line.

  Summons and the shown-idle reading bring the launcher up in front: they are skipped with
  -Hidden.

  Memory is read per state: hidden after the start, hidden again after the summons, and shown with
  the caret blinking. Each hidden reading is taken twice (a working set refills and trims), and
  each state also reads the app's GPU memory (the GPU Process Memory counters, dedicated and
  shared) and asks the app for its own readout (`flashrail.exe --memory`, forwarded like a summon),
  whose lines name the owners of what it holds.

.PARAMETER Bin
  The folder holding flashrail.exe and flashrail-app.exe. Defaults to target\release.

.PARAMETER Data
  The measured instance's data folder. Defaults to target\tmp\<Instance>-data; give one outside
  target when a build's disk prune could clean target during the run.

.PARAMETER HiddenSettleSeconds
  How long the launcher is left hidden after the summons before the second hidden reading, so the
  app's own hidden trim has run.

.PARAMETER Readout
  Asks the app for its own memory readout in each state. A build without the readout takes
  `--memory` as a second launch and shows the launcher, so this is asked for, never assumed.

.PARAMETER IndexHome
  Leaves the preferences at their defaults, so the file index covers the home folder as it does
  for a person, instead of one empty folder. The person's own files can then wake a watch at rest,
  which is reported rather than failed.

.PARAMETER ExcludedFolders
  With -IndexHome, the file preferences' excluded folders in place of the defaults, written as a
  person would write them (`%USERPROFILE%\iPhone Backups`).

.PARAMETER SelfCheck
  Runs the meter's own checks and nothing else.

.PARAMETER Baseline
  Reads the running sill.exe's tree (v0.4.8) over one sample, without sending it anything, and
  nothing else.

.EXAMPLE
  pwsh -NoProfile -File scripts/measure-native.ps1 -SelfCheck
  pwsh -NoProfile -File scripts/measure-native.ps1 -Out target\tmp\native.json
#>
[CmdletBinding()]
param(
    [string]$Bin,
    [string]$Instance = 'measure',
    [int]$SettleSeconds = 30,
    [int]$SampleSeconds = 20,
    [int]$Quits = 20,
    [int]$Summons = 20,
    [string]$Data,
    [int]$HiddenSettleSeconds = 40,
    [switch]$Readout,
    [switch]$IndexHome,
    [string[]]$ExcludedFolders,
    [switch]$Hidden,
    [switch]$SelfCheck,
    [switch]$Baseline,
    [string]$Out
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $Bin) { $Bin = Join-Path $root 'target\release' }

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class Meter {
    const uint PROCESS_QUERY_LIMITED_INFORMATION = 0x1000;
    const uint THREAD_QUERY_LIMITED_INFORMATION = 0x0800;
    const uint TH32CS_SNAPTHREAD = 0x4;

    [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
    [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr OpenThread(uint access, bool inherit, int tid);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
    [DllImport("kernel32.dll")] static extern bool QueryProcessCycleTime(IntPtr h, out ulong cycles);
    [DllImport("kernel32.dll")] static extern bool QueryThreadCycleTime(IntPtr h, out ulong cycles);
    [DllImport("kernel32.dll")] static extern IntPtr GetCurrentThread();
    [DllImport("kernel32.dll")] static extern int GetThreadDescription(IntPtr h, out IntPtr text);
    [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr p);
    [DllImport("kernel32.dll")] static extern bool GetThreadTimes(IntPtr h, out long created, out long exited, out long kernel, out long user);
    [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr CreateToolhelp32Snapshot(uint flags, uint pid);
    [DllImport("kernel32.dll")] static extern bool Thread32First(IntPtr snap, ref THREADENTRY32 e);
    [DllImport("kernel32.dll")] static extern bool Thread32Next(IntPtr snap, ref THREADENTRY32 e);
    [DllImport("psapi.dll", SetLastError = true)] static extern bool GetProcessMemoryInfo(IntPtr h, out COUNTERS c, uint size);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out int pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
    delegate bool EnumProc(IntPtr h, IntPtr l);

    [StructLayout(LayoutKind.Sequential)]
    struct THREADENTRY32 { public uint dwSize, cntUsage, th32ThreadID, th32OwnerProcessID; public int tpBasePri, tpDeltaPri; public uint dwFlags; }

    [StructLayout(LayoutKind.Sequential)]
    struct COUNTERS {
        public uint cb, PageFaultCount;
        public UIntPtr PeakWorkingSetSize, WorkingSetSize, QuotaPeakPagedPoolUsage, QuotaPagedPoolUsage,
            QuotaPeakNonPagedPoolUsage, QuotaNonPagedPoolUsage, PagefileUsage, PeakPagefileUsage,
            PrivateUsage, PrivateWorkingSetSize;
        public ulong SharedCommitUsage;
    }

    [DllImport("ntdll.dll")] static extern int NtQueryInformationThread(IntPtr h, int cls, out IntPtr info, int size, IntPtr returned);
    const uint THREAD_QUERY_INFORMATION = 0x0040;
    const int ThreadQuerySetWin32StartAddress = 9;

    public class Thread_ { public int Id; public string Name; public ulong Cycles; public long Created; public string Start; }

    /// Where a thread began, as module+offset: what names a thread nobody named.
    static string StartOf(int tid, ProcessModuleCollection modules) {
        IntPtr h = OpenThread(THREAD_QUERY_INFORMATION | THREAD_QUERY_LIMITED_INFORMATION, false, tid);
        if (h == IntPtr.Zero) return "";
        IntPtr at;
        int status = NtQueryInformationThread(h, ThreadQuerySetWin32StartAddress, out at, IntPtr.Size, IntPtr.Zero);
        CloseHandle(h);
        if (status != 0 || modules == null) return "";
        long a = at.ToInt64();
        foreach (ProcessModule m in modules) {
            long b = m.BaseAddress.ToInt64();
            if (a >= b && a < b + m.ModuleMemorySize) return string.Format("{0}+0x{1:x}", m.ModuleName, a - b);
        }
        return string.Format("0x{0:x}", a);
    }

    public static ulong ProcessCycles(int pid) {
        IntPtr h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid);
        if (h == IntPtr.Zero) return 0;
        ulong c; QueryProcessCycleTime(h, out c); CloseHandle(h); return c;
    }

    /// Private working set and commit, in bytes.
    public static ulong[] Memory(int pid) {
        IntPtr h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid);
        if (h == IntPtr.Zero) return new ulong[] { 0, 0 };
        COUNTERS c;
        bool ok = GetProcessMemoryInfo(h, out c, (uint)Marshal.SizeOf(typeof(COUNTERS)));
        CloseHandle(h);
        if (!ok) return new ulong[] { 0, 0 };
        return new ulong[] { c.PrivateWorkingSetSize.ToUInt64(), c.PrivateUsage.ToUInt64() };
    }

    public static Thread_[] Threads(int pid) {
        var list = new List<Thread_>();
        ProcessModuleCollection modules = null;
        try { modules = Process.GetProcessById(pid).Modules; } catch (Exception) { }
        IntPtr snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        var e = new THREADENTRY32(); e.dwSize = (uint)Marshal.SizeOf(typeof(THREADENTRY32));
        if (Thread32First(snap, ref e)) {
            do {
                if (e.th32OwnerProcessID != (uint)pid) continue;
                IntPtr h = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, (int)e.th32ThreadID);
                if (h == IntPtr.Zero) continue;
                var t = new Thread_ { Id = (int)e.th32ThreadID, Name = "" };
                QueryThreadCycleTime(h, out t.Cycles);
                IntPtr text;
                if (GetThreadDescription(h, out text) >= 0 && text != IntPtr.Zero) { t.Name = Marshal.PtrToStringUni(text); LocalFree(text); }
                long ex, k, u; GetThreadTimes(h, out t.Created, out ex, out k, out u);
                CloseHandle(h);
                t.Start = t.Name == "" ? StartOf(t.Id, modules) : "";
                list.Add(t);
            } while (Thread32Next(snap, ref e));
        }
        CloseHandle(snap);
        return list.ToArray();
    }

    /// One core's cycles per second, from a thread spun for `ms`.
    public static double CyclesPerSecond(int ms) {
        double rate = 0;
        var t = new Thread(() => {
            ulong a, b; IntPtr me = GetCurrentThread();
            var w = Stopwatch.StartNew(); QueryThreadCycleTime(me, out a);
            while (w.ElapsedMilliseconds < ms) { }
            QueryThreadCycleTime(me, out b);
            rate = (b - a) / w.Elapsed.TotalSeconds;
        });
        t.Start(); t.Join();
        return rate;
    }

    /// The cycles a thread spends over `ms` while spinning, or while sleeping.
    public static ulong ThreadSpend(bool spin, int ms) {
        ulong spent = 0;
        var t = new Thread(() => {
            ulong a, b; IntPtr me = GetCurrentThread();
            QueryThreadCycleTime(me, out a);
            var w = Stopwatch.StartNew();
            if (spin) { while (w.ElapsedMilliseconds < ms) { } } else { Thread.Sleep(ms); }
            QueryThreadCycleTime(me, out b);
            spent = b - a;
        });
        t.Start(); t.Join();
        return spent;
    }

    /// How far this process's private working set moves when `mb` megabytes are touched.
    public static double TouchedGrowthMB(int mb) {
        int pid = Process.GetCurrentProcess().Id;
        long size = (long)mb << 20;
        ulong before = Memory(pid)[0];
        IntPtr block = Marshal.AllocHGlobal((IntPtr)size);
        for (long at = 0; at < size; at += 4096) Marshal.WriteByte(block, (int)at, 1);
        ulong after = Memory(pid)[0];
        Marshal.FreeHGlobal(block);
        return ((double)after - before) / (1 << 20);
    }

    [DllImport("kernel32.dll")] static extern bool GetProcessHandleCount(IntPtr h, out uint count);
    [DllImport("user32.dll")] static extern uint GetGuiResources(IntPtr h, uint flags);

    /// Kernel handles, GDI objects and USER objects the process holds.
    public static uint[] Handles(int pid) {
        IntPtr h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid);
        if (h == IntPtr.Zero) return new uint[] { 0, 0, 0 };
        uint kernel; GetProcessHandleCount(h, out kernel);
        uint gdi = GetGuiResources(h, 0), user = GetGuiResources(h, 1);
        CloseHandle(h);
        return new uint[] { kernel, gdi, user };
    }

    /// Visible top-level windows of `pid` titled `title`.
    public static int VisibleWindows(int pid, string title) {
        int n = 0;
        EnumWindows((h, l) => {
            int owner; GetWindowThreadProcessId(h, out owner);
            if (owner == pid && IsWindowVisible(h)) {
                var s = new StringBuilder(256); GetWindowText(h, s, 256);
                if (s.ToString() == title) n++;
            }
            return true;
        }, IntPtr.Zero);
        return n;
    }
}
'@

$qpc = [System.Diagnostics.Stopwatch]::Frequency

function Fail([string]$why) { Write-Output "measure-native: FAIL $why"; exit 1 }

# ---- the meter's own checks -------------------------------------------------------------------

function Test-Meter {
    $rate = [Meter]::CyclesPerSecond(200)
    $own = [Meter]::ProcessCycles($PID)
    $spin = [Meter]::ThreadSpend($true, 500) / ($rate * 0.5)
    $process = ([Meter]::ProcessCycles($PID) - $own) / ($rate * 0.5)
    $sleep = [Meter]::ThreadSpend($false, 500) / ($rate * 0.5)
    $grew = [Meter]::TouchedGrowthMB(64)
    $child = Start-Process -FilePath "$env:WINDIR\System32\cmd.exe" -ArgumentList '/c', 'ping -n 3 127.0.0.1 >nul' -WindowStyle Hidden -PassThru
    $found = @(Get-Tree $PID | Where-Object { $_.ProcessId -eq $child.Id }).Count
    $child | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
    $checks = @(
        @{ ok = ($rate -gt 5e8 -and $rate -lt 1e10); what = ('one core runs {0:N2} Gcycles/s' -f ($rate / 1e9)) },
        @{ ok = ($spin -gt 0.8 -and $spin -lt 1.2); what = ('a spinning thread reads {0:N3} of a core' -f $spin) },
        @{ ok = ($process -ge 0.9 * $spin); what = ('the process holding it reads {0:N3} of a core over the spin' -f $process) },
        @{ ok = ($sleep -lt 0.001); what = ('a sleeping thread reads {0:N6} of a core' -f $sleep) },
        @{ ok = ($grew -gt 60 -and $grew -lt 70); what = ('64 MB touched moves the private working set by {0:N1} MB' -f $grew) },
        @{ ok = ($found -eq 1); what = ('a child of this shell is found in its tree: {0}' -f $found) }
    )
    foreach ($c in $checks) {
        if (-not $c.ok) { Fail "self-check: $($c.what)" }
        # Written to the host: what this function outputs is its answer.
        Write-Host "measure-native: self-check ok: $($c.what)"
    }
    return $rate
}

# ---- the budgets --------------------------------------------------------------------------------

# Each native row's budget, in the words docs/budgets.md gives it, by the row's id. The numbers are
# read from scripts/benchmarks.json, never typed here, so a budget changed there is the one checked.
function Read-Budgets([string]$Path) {
    $by = @{}
    foreach ($row in (Get-Content -Raw $Path | ConvertFrom-Json).native.rows) { $by[$row.id] = $row.budget }
    return $by
}

# The number written before `$Unit` in a budget's words ("0.1 % of one core", "0 switches, 2 MB",
# "4,000 ms"), with its thousands commas out.
function Get-Limit([hashtable]$Budgets, [string]$Id, [string]$Unit) {
    if (-not $Budgets.ContainsKey($Id)) { throw "scripts/benchmarks.json has no native row $Id" }
    if ($Budgets[$Id] -notmatch ('(?<n>[\d,]*\.?\d+)\s*' + [regex]::Escape($Unit))) { throw "the budget '$($Budgets[$Id])' of $Id has no number in $Unit" }
    return [double]($Matches.n -replace ',', '')
}

# The readings a run took, as the five native rows are measured: the app's share of a core hidden
# (percent), the watches' and the supervisor's context switches, the supervisor's private memory,
# the cold start and the summon medians. A reading of $null was not taken in this run.
function Get-Readings($Result, [bool]$HomeIndexed) {
    $hidden = @($Result.hidden)
    $named = { param($name) @($hidden | ForEach-Object { $_.Processes } | Where-Object Name -eq $name) }
    $switches = { param($threads) (@($threads | Where-Object { $null -ne $_.Switches }) | Measure-Object Switches -Sum).Sum }
    $loops = @($hidden | ForEach-Object { $_.Processes } | ForEach-Object { $_.Threads } | Where-Object Name -eq 'notify-rs windows loop')
    $sup = & $named 'flashrail.exe'
    $app = & $named 'flashrail-app.exe'
    return @{
        AppCorePercent      = ($app | ForEach-Object { $_.Core * 100 } | Measure-Object -Maximum).Maximum
        NotifySwitches      = $(if ($HomeIndexed) { $null } else { & $switches $loops })
        SupervisorSwitches  = ($sup | ForEach-Object { & $switches $_.Threads } | Measure-Object -Maximum).Maximum
        SupervisorPrivateMB = ($sup | ForEach-Object PrivateMB | Measure-Object -Maximum).Maximum
        ColdMedianMs        = $Result.coldMs.median
        SummonMedianMs      = $Result.summonOwnMs.median
    }
}

# What is over its budget: one line for each reading above the number its row gives, none when
# every reading is within.
function Test-Budgets([hashtable]$Reading, [hashtable]$Budgets) {
    $rows = @(
        @{ Id = 'native-app-at-rest'; Key = 'AppCorePercent'; Unit = '%'; What = '% of one core, the app hidden' },
        @{ Id = 'native-watches-at-rest'; Key = 'NotifySwitches'; Unit = 'switches'; What = 'context switches on the notify loops' },
        @{ Id = 'native-supervisor-at-rest'; Key = 'SupervisorSwitches'; Unit = 'switches'; What = 'context switches in the supervisor' },
        @{ Id = 'native-supervisor-at-rest'; Key = 'SupervisorPrivateMB'; Unit = 'MB'; What = 'MB private in the supervisor' },
        @{ Id = 'native-cold-start'; Key = 'ColdMedianMs'; Unit = 'ms'; What = 'ms cold start, the median' },
        @{ Id = 'native-summon'; Key = 'SummonMedianMs'; Unit = 'ms'; What = 'ms summon, the median' }
    )
    $over = @()
    foreach ($row in $rows) {
        $limit = Get-Limit $Budgets $row.Id $row.Unit
        $read = $Reading[$row.Key]
        if ($null -ne $read -and $read -gt $limit) { $over += ("{0}: {1:N3} {2}, over its budget of {3}" -f $row.Id, $read, $row.What, $Budgets[$row.Id]) }
    }
    return $over
}

# The budget check's own check: readings under every budget pass, and each reading taken over its
# own budget is named, so a check that has stopped comparing cannot pass a run.
function Test-BudgetCheck([hashtable]$Budgets) {
    $limits = @{
        AppCorePercent = Get-Limit $Budgets 'native-app-at-rest' '%'
        NotifySwitches = Get-Limit $Budgets 'native-watches-at-rest' 'switches'
        SupervisorSwitches = Get-Limit $Budgets 'native-supervisor-at-rest' 'switches'
        SupervisorPrivateMB = Get-Limit $Budgets 'native-supervisor-at-rest' 'MB'
        ColdMedianMs = Get-Limit $Budgets 'native-cold-start' 'ms'
        SummonMedianMs = Get-Limit $Budgets 'native-summon' 'ms'
    }
    $within = @{}
    foreach ($key in $limits.Keys) { $within[$key] = $limits[$key] }
    $held = Test-Budgets $within $Budgets
    if ($held.Count) { Fail "self-check: readings at their budgets were called over: $($held -join '; ')" }
    foreach ($key in $limits.Keys) {
        $over = $within.Clone()
        $over[$key] = $limits[$key] + [math]::Max(1, $limits[$key])
        $named = Test-Budgets $over $Budgets
        if ($named.Count -ne 1) { Fail "self-check: a $key reading over its budget was not named once: $($named -join '; ')" }
    }
    Write-Host "measure-native: self-check ok: a reading over any of the $($limits.Count) budgets is named, and readings at them pass"
}

# ---- processes ----------------------------------------------------------------------------------

# Every process under `pid` by ParentProcessId, and `pid` itself, with its image path. A process
# made before its parent is another's that was given a reused pid.
function Get-Tree([int]$Top) {
    $all = @(Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId, Name, ExecutablePath, CreationDate)
    $tree = @($all | Where-Object { $_.ProcessId -eq $Top })
    $frontier = @($Top)
    while ($frontier.Count) {
        $next = @($all | Where-Object { $frontier -contains $_.ParentProcessId -and $_.ProcessId -ne $Top -and $_.CreationDate -ge ($all | Where-Object ProcessId -eq $Top).CreationDate })
        $tree += $next
        $frontier = @($next | ForEach-Object ProcessId)
    }
    return $tree
}

function Start-Exe([string]$Exe, [string[]]$Arguments = @()) {
    $info = [System.Diagnostics.ProcessStartInfo]::new($Exe)
    foreach ($a in $Arguments) { $info.ArgumentList.Add($a) }
    $info.UseShellExecute = $false
    $info.WorkingDirectory = $root
    $info.Environment['FLASHRAIL_TEST_INSTANCE'] = "$Instance;$data"
    return [System.Diagnostics.Process]::Start($info)
}

function Wait-Until([scriptblock]$What, [double]$Seconds, [string]$Why) {
    $w = [System.Diagnostics.Stopwatch]::StartNew()
    while ($w.Elapsed.TotalSeconds -lt $Seconds) {
        $got = & $What
        if ($got) { return $got }
        Start-Sleep -Milliseconds 2
    }
    throw "never: $Why (after $Seconds s)"
}

function Read-Lines([string]$Path) {
    if (-not (Test-Path $Path)) { return @() }
    $stream = [System.IO.File]::Open($Path, 'Open', 'Read', 'ReadWrite,Delete')
    try { return @(([System.IO.StreamReader]::new($stream)).ReadToEnd() -split "`r?`n") } finally { $stream.Dispose() }
}

# The app this supervisor started: its child named flashrail-app.exe, from $Bin.
function Get-App([int]$Supervisor) {
    $app = @(Get-Tree $Supervisor | Where-Object { $_.Name -eq 'flashrail-app.exe' })
    if ($app.Count -ne 1) { return $null }
    if ($app[0].ExecutablePath -ne $appExe) { Fail "the app is $($app[0].ExecutablePath), not $appExe" }
    return $app[0].ProcessId
}

# Starts the pair and waits for the app's ready line; gives the supervisor, the app and the cold
# start (from here to the line's own time) in milliseconds.
function Start-Pair {
    $seen = (Read-Lines $appLog).Count
    $began = [DateTime]::Now
    $sup = Start-Exe $supExe
    $line = Wait-Until { Read-Lines $appLog | Select-Object -Skip $seen | Where-Object { $_ -match '^(\d\d):(\d\d):(\d\d)\.(\d\d\d) ready in (\d+) ms' } | Select-Object -First 1 } 30 'the app says it is ready'
    $null = $line -match '^(\d\d):(\d\d):(\d\d)\.(\d\d\d) ready in (\d+) ms'
    $at = $began.Date.AddHours([int]$Matches[1]).AddMinutes([int]$Matches[2]).AddSeconds([int]$Matches[3]).AddMilliseconds([int]$Matches[4])
    $ready = [int]$Matches[5]
    $app = [System.Diagnostics.Process]::GetProcessById((Wait-Until { Get-App $sup.Id } 10 'the supervisor has its app'))
    # Opened now, while it runs, so its exit code can be read once it has gone.
    $null = $app.Handle
    return [pscustomobject]@{ Sup = $sup; App = $app; Cold = ($at - $began).TotalMilliseconds; Ready = $ready }
}

function Stop-Pair($Pair) {
    $peer = Start-Exe $supExe @('--quit')
    if (-not $Pair.Sup.WaitForExit(30000)) { throw 'the supervisor did not exit within 30 s of --quit' }
    $null = $peer.WaitForExit(10000)
    return $Pair.Sup.ExitCode
}

# A process's GPU memory in MB, dedicated and shared, summed over its adapters: the GPU Process
# Memory counters Task Manager's GPU columns read. Zero for a process with no device.
function Get-GpuMemory([int]$Id) {
    $dedicated = 0.0; $shared = 0.0
    $paths = "\GPU Process Memory(pid_$($Id)_*)\Dedicated Usage", "\GPU Process Memory(pid_$($Id)_*)\Shared Usage"
    foreach ($s in (Get-Counter $paths -ErrorAction SilentlyContinue).CounterSamples) {
        if ($s.Path -match 'dedicated usage$') { $dedicated += $s.CookedValue } else { $shared += $s.CookedValue }
    }
    return [pscustomobject]@{ DedicatedMB = $dedicated / 1MB; SharedMB = $shared / 1MB }
}

# The app's own readout of what it holds: `flashrail.exe --memory` is forwarded to it, and it writes
# lines starting `memory:` to its log. Gives those lines, or none from a build that has no readout.
function Get-Readout {
    $seen = (Read-Lines $appLog).Count
    $peer = Start-Exe $supExe @('--memory')
    $null = $peer.WaitForExit(10000)
    $w = [System.Diagnostics.Stopwatch]::StartNew()
    while ($w.Elapsed.TotalSeconds -lt 5) {
        $lines = @(Read-Lines $appLog | Select-Object -Skip $seen | Where-Object { $_ -match '^\S+ memory: ' })
        if ($lines | Where-Object { $_ -match 'memory: end' }) { return @($lines | Where-Object { $_ -notmatch 'memory: end' } | ForEach-Object { $_ -replace '^\S+ ', '' }) }
        Start-Sleep -Milliseconds 50
    }
    return @()
}

function Write-Readout([string[]]$Lines, [string]$When) {
    if (-not $Lines.Count) { Write-Output "measure-native: the app gave no memory readout $When"; return }
    Write-Output "measure-native: the app's readout, $($When):"
    foreach ($l in $Lines) { Write-Output "  $l" }
}

# Cycles and private memory of every process of the tree and every thread of each, over $Seconds.
function Measure-Idle([int]$Top, [int]$Seconds, [double]$Rate) {
    $procs = @(Get-Tree $Top)
    $cs = { param($ids) $by = @{}; foreach ($id in $ids) { foreach ($t in Get-CimInstance Win32_PerfRawData_PerfProc_Thread -Filter "IDProcess=$id") { $by["$id/$($t.IDThread)"] = [int64]$t.ContextSwitchesPersec } }; $by }
    $ids = @($procs | ForEach-Object ProcessId)
    $switches0 = & $cs $ids
    $p0 = @{}; $t0 = @{}
    foreach ($id in $ids) { $p0[$id] = [Meter]::ProcessCycles($id); foreach ($t in [Meter]::Threads($id)) { $t0["$id/$($t.Id)"] = $t.Cycles } }
    $w = [System.Diagnostics.Stopwatch]::StartNew()
    Start-Sleep -Seconds $Seconds
    $p1 = @{}; $threads = @()
    foreach ($id in $ids) {
        $p1[$id] = [Meter]::ProcessCycles($id)
        foreach ($t in [Meter]::Threads($id)) { $threads += [pscustomobject]@{ Pid = $id; Id = $t.Id; Name = $t.Name; Start = $t.Start; Created = $t.Created; Cycles = $t.Cycles - [uint64]($t0["$id/$($t.Id)"] ?? $t.Cycles) } }
    }
    $elapsed = $w.Elapsed.TotalSeconds
    $switches1 = & $cs $ids
    $rows = foreach ($p in $procs) {
        $id = $p.ProcessId
        $mem = [Meter]::Memory($id)
        $gpu = Get-GpuMemory $id
        $held = [Meter]::Handles($id)
        $mine = @($threads | Where-Object Pid -eq $id | Sort-Object Created)
        $main = $mine | Select-Object -First 1
        $named = foreach ($t in $mine) {
            $key = "$id/$($t.Id)"
            $sw = if ($switches0.ContainsKey($key) -and $switches1.ContainsKey($key)) { $switches1[$key] - $switches0[$key] } else { $null }
            [pscustomobject]@{ Name = $(if ($t -eq $main) { 'main' } elseif ($t.Name) { $t.Name } else { "tid $($t.Id) from $($t.Start)" }); Cycles = $t.Cycles; Core = $t.Cycles / ($Rate * $elapsed); Switches = $sw }
        }
        [pscustomobject]@{
            Name = $p.Name; Pid = $id
            Cycles = $p1[$id] - $p0[$id]
            Core = ($p1[$id] - $p0[$id]) / ($Rate * $elapsed)
            PrivateMB = $mem[0] / 1MB; CommitMB = $mem[1] / 1MB
            GpuDedicatedMB = $gpu.DedicatedMB; GpuSharedMB = $gpu.SharedMB
            ThreadCount = $mine.Count
            KernelHandles = $held[0]; GdiObjects = $held[1]; UserObjects = $held[2]
            Threads = @($named)
        }
    }
    return [pscustomobject]@{ Seconds = $elapsed; Processes = @($rows) }
}

function Write-Idle($Reading, [string]$When) {
    Write-Output ("measure-native: idle, {0}, over {1:N1} s:" -f $When, $Reading.Seconds)
    foreach ($p in $Reading.Processes) {
        Write-Output ("  {0} pid {1}: {2:N0} cycles, {3:P4} of a core, private {4:N1} MB, commit {5:N1} MB, GPU dedicated {6:N1} MB, shared {7:N1} MB, {8} threads, handles {9} kernel, {10} GDI, {11} USER" -f $p.Name, $p.Pid, $p.Cycles, $p.Core, $p.PrivateMB, $p.CommitMB, $p.GpuDedicatedMB, $p.GpuSharedMB, $p.ThreadCount, $p.KernelHandles, $p.GdiObjects, $p.UserObjects)
        foreach ($t in $p.Threads | Where-Object { $_.Cycles -gt 0 -or $_.Name -in 'main', 'VSyncProvider', 'relay', 'acks', 'flashrail-link-in', 'flashrail-link-out' }) {
            Write-Output ("    {0}: {1:N0} cycles ({2:P5}), {3} context switches" -f $t.Name, $t.Cycles, $t.Core, $t.Switches)
        }
    }
    $sum = ($Reading.Processes | Measure-Object PrivateMB -Sum).Sum
    Write-Output ("  tree: {0} processes, private working set {1:N1} MB" -f $Reading.Processes.Count, $sum)
}

# ---- the run ------------------------------------------------------------------------------------

$rate = Test-Meter
$budgets = Read-Budgets (Join-Path $root 'scripts\benchmarks.json')
Test-BudgetCheck $budgets
if ($SelfCheck) { Write-Output 'measure-native: self-check passed'; exit 0 }

if ($Baseline) {
    $running = @(Get-CimInstance Win32_Process -Property ProcessId, Name, CreationDate | Where-Object { $_.Name -eq 'sill.exe' } | Sort-Object CreationDate)
    if (-not $running.Count) { Fail 'no sill.exe runs, so v0.4.8 cannot be read' }
    Write-Idle (Measure-Idle $running[0].ProcessId $SampleSeconds $rate) "v0.4.8's sill.exe as it runs"
    exit 0
}

$supExe = Join-Path $Bin 'flashrail.exe'
$appExe = Join-Path $Bin 'flashrail-app.exe'
foreach ($e in $supExe, $appExe) { if (-not (Test-Path $e)) { Fail "no $e" } }
$supExe = (Resolve-Path $supExe).Path
$appExe = (Resolve-Path $appExe).Path
$data = if ($Data) { $Data } else { Join-Path $root "target\tmp\$Instance-data" }
$appLog = Join-Path $data 'flashrail.log'
$supLog = Join-Path $data 'supervisor.log'

$mine = @(Get-CimInstance Win32_Process -Property ProcessId, ExecutablePath | Where-Object { $_.ExecutablePath -in $supExe, $appExe })
if ($mine.Count) { Fail "a pair from $Bin already runs (pid $($mine.ProcessId -join ', ')); stop it first" }
$v048 = @(Get-CimInstance Win32_Process -Property ProcessId, Name | Where-Object { $_.Name -eq 'sill.exe' })
Write-Output ("measure-native: v0.4.8's sill.exe running: {0}" -f $(if ($v048.Count) { "pid $($v048.ProcessId -join ', ') (read it with -Baseline)" } else { 'none' }))
if (Test-Path $data) { Remove-Item -Recurse -Force $data }
$null = New-Item -ItemType Directory -Force $data
# The file index watches one empty folder of the instance's own, not the home folder: a reading
# at rest is the pair at rest, not the person's own files changing under a watch.
$watched = Join-Path $data 'watched'
$null = New-Item -ItemType Directory -Force $watched
$prefs = if ($IndexHome -and $ExcludedFolders) {
    @{ files = @{ excludedFolders = @($ExcludedFolders) } } | ConvertTo-Json -Depth 4 -Compress
} elseif ($IndexHome) { '{}' } else { @{ files = @{ roots = @($watched) } } | ConvertTo-Json -Depth 4 -Compress }
Set-Content -Path (Join-Path $data 'preferences.json') -Value $prefs -NoNewline

$result = [ordered]@{ bin = $Bin; coreGcyclesPerSecond = $rate / 1e9 }
$result.sizes = [ordered]@{ supervisorBytes = (Get-Item $supExe).Length; appBytes = (Get-Item $appExe).Length }
Write-Output ("measure-native: sizes: flashrail.exe {0:N0} bytes ({1:N2} MB), flashrail-app.exe {2:N0} bytes ({3:N2} MB)" -f $result.sizes.supervisorBytes, ($result.sizes.supervisorBytes / 1MB), $result.sizes.appBytes, ($result.sizes.appBytes / 1MB))
$refresh = @(Get-CimInstance Win32_VideoController | ForEach-Object CurrentRefreshRate | Where-Object { $_ })
$result.refreshHz = $refresh
Write-Output "measure-native: refresh rate(s) $($refresh -join ', ') Hz"
$stat = { param($xs) $s = @($xs | Sort-Object); [ordered]@{ n = $s.Count; min = $s[0]; median = $s[[int][math]::Floor(($s.Count - 1) / 2)]; max = $s[-1] } }

$started = @()
try {
    # The first start fills the data folder (index, icon cache); its cold start is kept apart.
    $first = Start-Pair; $started += $first
    Write-Output ("measure-native: first start: cold {0:N0} ms (app's own ready {1} ms)" -f $first.Cold, $first.Ready)
    Start-Sleep -Seconds $SettleSeconds
    $code = Stop-Pair $first
    $result.firstColdMs = $first.Cold

    $colds = @(); $readies = @(); $bodies = @(); $broken = @()
    for ($i = 1; $i -le $Quits * 2; $i++) {
        $pair = Start-Pair; $started += $pair
        $colds += $pair.Cold; $readies += $pair.Ready
        Start-Sleep -Seconds 2
        if ($i % 2) {
            $seen = (Read-Lines $supLog).Count
            $code = Stop-Pair $pair
            if ($code -ne 0) { throw "--quit: the supervisor exited $code" }
            $lines = Read-Lines $supLog | Select-Object -Skip $seen
            $mark = $lines | Where-Object { $_ -match 'Quitting restart=false' } | Select-Object -Last 1
            $decided = $lines | Where-Object { $_ -match 'decide code=0x0 ' } | Select-Object -Last 1
            if (-not $mark -or -not $decided) { throw "--quit: no Quitting or decide line in the supervisor's log" }
            $null = $mark -match 'qpc=(\d+)'; $a = [int64]$Matches[1]
            $null = $decided -match 'qpc=(\d+)'; $b = [int64]$Matches[1]
            $bodies += ($b - $a) * 1000.0 / $qpc
        } else {
            $w = [System.Diagnostics.Stopwatch]::StartNew()
            $pair.Sup.Kill()
            if (-not $pair.App.WaitForExit(30000)) { throw 'the app outlived its supervisor by 30 s' }
            $broken += $w.Elapsed.TotalMilliseconds
            if ($pair.App.ExitCode -ne 0) { throw "the app ended $($pair.App.ExitCode) after its pipe broke" }
        }
    }
    $result.coldMs = & $stat $colds
    $result.readyMs = & $stat $readies
    $result.quitBodyMs = & $stat $bodies
    $result.brokenPipeMs = & $stat $broken
    Write-Output ("measure-native: cold start over {0} starts: min {1:N0}, median {2:N0}, max {3:N0} ms (the app's own ready: median {4} ms)" -f $result.coldMs.n, $result.coldMs.min, $result.coldMs.median, $result.coldMs.max, $result.readyMs.median)
    Write-Output ("measure-native: --quit body over {0}: min {1:N1}, median {2:N1}, max {3:N1} ms" -f $result.quitBodyMs.n, $result.quitBodyMs.min, $result.quitBodyMs.median, $result.quitBodyMs.max)
    Write-Output ("measure-native: supervisor ended, the app's end over {0}: min {1:N1}, median {2:N1}, max {3:N1} ms" -f $result.brokenPipeMs.n, $result.brokenPipeMs.min, $result.brokenPipeMs.median, $result.brokenPipeMs.max)

    # Idle, hidden: a fresh pair settled, read twice.
    $pair = Start-Pair; $started += $pair
    Start-Sleep -Seconds $SettleSeconds
    $hiddenA = Measure-Idle $pair.Sup.Id $SampleSeconds $rate
    Write-Idle $hiddenA 'hidden, first'
    $hiddenB = Measure-Idle $pair.Sup.Id $SampleSeconds $rate
    Write-Idle $hiddenB 'hidden, second'
    $result.hidden = @($hiddenA, $hiddenB)
    # At rest no watcher's loop wakes: notify waits with no timeout (vendor/notify, hunk N1), so a
    # switch there is a change under a watched folder or a timeout come back. The graphics
    # driver's own thread, which any live Direct3D 11 device has, is the accepted floor: named
    # with its figure, not failed.
    foreach ($reading in $hiddenA, $hiddenB) {
        $loops = @($reading.Processes | ForEach-Object { $_.Threads } | Where-Object Name -eq 'notify-rs windows loop')
        if (-not $loops.Count) { throw 'no notify-rs windows loop thread was read, so the watchers at rest went unchecked' }
        foreach ($t in $loops) {
            if ($t.Switches -ne 0 -and $IndexHome) { Write-Output ("measure-native: a notify-rs windows loop switched {0} times: the home folder changed under its watch" -f $t.Switches); continue }
            if ($t.Switches -ne 0) { throw ("a notify-rs windows loop switched {0} times in {1:N1} s hidden: its wait has a timeout again, or a watched folder changed during the reading" -f $t.Switches, $reading.Seconds) }
        }
        Write-Output ("measure-native: at rest: {0} notify-rs windows loop threads, 0 context switches each" -f $loops.Count)
        foreach ($t in $reading.Processes | ForEach-Object { $_.Threads } | Where-Object { $_.Name -match 'nvwgf2um|igd|amdx' -and $_.Switches -gt 0 }) {
            Write-Output ("measure-native: at rest, the accepted floor: the graphics driver's {0}: {1:N0} cycles ({2:P5}), {3} context switches" -f $t.Name, $t.Cycles, $t.Core, $t.Switches)
        }
    }
    if ($Readout) {
        $result.hiddenReadout = Get-Readout
        Write-Readout $result.hiddenReadout 'hidden after the start'
    }

    if (-not $Hidden) {
        $appPid = $pair.App.Id
        $visible = { [Meter]::VisibleWindows($appPid, 'Flashrail') -gt 0 }
        $seen = (Read-Lines $appLog).Count
        $external = @(); $memory = @(); $cycle = @()
        for ($i = 1; $i -le $Summons; $i++) {
            $w = [System.Diagnostics.Stopwatch]::StartNew()
            $peer = Start-Exe $supExe
            $null = Wait-Until $visible 10 "summon $i shows the launcher"
            $external += $w.Elapsed.TotalMilliseconds
            $null = $peer.WaitForExit(10000)
            Start-Sleep -Milliseconds 400
            $peer = Start-Exe $supExe
            $null = Wait-Until { -not (& $visible) } 10 "the second launch after summon $i puts it away"
            $null = $peer.WaitForExit(10000)
            Start-Sleep -Milliseconds 300
            if ($i -eq 1 -or $i -eq $Summons) { $memory += [Meter]::Memory($appPid)[0] / 1MB }
            # Summon 2 against the last, so the first show's own costs are not counted as growth.
            if ($i -eq 2 -or $i -eq $Summons) {
                $cycle += , @(([Meter]::Memory($appPid)[0] / 1MB), [Meter]::Handles($appPid))
            }
        }
        if ($cycle.Count -eq 2) {
            $result.cycleFrom2 = @{ privateMB = @($cycle[0][0], $cycle[1][0]); handles = @(($cycle[0][1] -join ','), ($cycle[1][1] -join ',')) }
            Write-Output ("measure-native: summon 2 against summon {0}: private working set {1:N1} then {2:N1} MB; handles (kernel, GDI, USER) {3} then {4}" -f $Summons, $cycle[0][0], $cycle[1][0], ($cycle[0][1] -join ', '), ($cycle[1][1] -join ', '))
        }
        $own = @(Read-Lines $appLog | Select-Object -Skip $seen | ForEach-Object { if ($_ -match 'summon (\d+) ms \((\d+) to show, (\d+) to paint\)') { [int]$Matches[1] } })
        $result.summonOwnMs = & $stat $own
        $result.summonExternalMs = & $stat $external
        $result.summonMemoryMB = $memory
        Write-Output ("measure-native: summon, the app's own (show to first focused frame) over {0}: min {1}, median {2}, max {3} ms" -f $result.summonOwnMs.n, $result.summonOwnMs.min, $result.summonOwnMs.median, $result.summonOwnMs.max)
        Write-Output ("measure-native: summon, second launch started to the window visible over {0}: min {1:N1}, median {2:N1}, max {3:N1} ms" -f $result.summonExternalMs.n, $result.summonExternalMs.min, $result.summonExternalMs.median, $result.summonExternalMs.max)
        Write-Output ("measure-native: app private working set after summon 1: {0:N1} MB, after summon {1}: {2:N1} MB" -f $memory[0], $Summons, $memory[-1])

        # Hidden again after the summons, once the app's own hidden trim has had time to run.
        Start-Sleep -Seconds $HiddenSettleSeconds
        $afterA = Measure-Idle $pair.Sup.Id $SampleSeconds $rate
        Write-Idle $afterA "hidden after $Summons summons, first"
        $afterB = Measure-Idle $pair.Sup.Id $SampleSeconds $rate
        Write-Idle $afterB "hidden after $Summons summons, second"
        $result.hiddenAfterSummons = @($afterA, $afterB)
        if ($Readout) {
            $result.hiddenAfterSummonsReadout = Get-Readout
            Write-Readout $result.hiddenAfterSummonsReadout "hidden after $Summons summons"
        }

        # Idle, shown with the caret blinking: read at once, inside the caret's timeout (Windows
        # stops a caret blinking 5 s after the last key by default).
        $peer = Start-Exe $supExe
        $null = Wait-Until $visible 10 'the launcher shows for the shown-idle reading'
        $null = $peer.WaitForExit(10000)
        $blinking = Measure-Idle $pair.Sup.Id 4 $rate
        Write-Idle $blinking 'shown, the caret blinking'
        $result.shownBlinking = $blinking
        if ($Readout) {
            $result.shownReadout = Get-Readout
            Write-Readout $result.shownReadout 'shown'
        }

        # Idle, shown: left alone past the caret's timeout, read twice (a working set refills
        # and trims), as each hidden state is.
        Start-Sleep -Seconds 6
        $shown = Measure-Idle $pair.Sup.Id $SampleSeconds $rate
        $still = & $visible
        Write-Idle $shown ("shown, first{0}" -f $(if ($still) { '' } else { ' (PUT AWAY DURING THE READING: not valid)' }))
        $shownB = Measure-Idle $pair.Sup.Id $SampleSeconds $rate
        $still = $still -and (& $visible)
        Write-Idle $shownB ("shown, second{0}" -f $(if ($still) { '' } else { ' (PUT AWAY DURING THE READING: not valid)' }))
        $result.shown = $shown; $result.shownSecond = $shownB; $result.shownStayed = [bool]$still
        if ($still) {
            $peer = Start-Exe $supExe
            $null = $peer.WaitForExit(10000)
        }
    }
    $code = Stop-Pair $pair
    if ($code -ne 0) { throw "the measured pair's supervisor exited $code" }

    # Every reading against the budget its row gives in scripts/benchmarks.json.
    $over = @(Test-Budgets (Get-Readings $result ([bool]$IndexHome)) $budgets)
    foreach ($line in $over) { Write-Output "measure-native: OVER BUDGET $line" }
    if ($over.Count) { throw "$($over.Count) reading(s) over their budgets" }
    Write-Output 'measure-native: every reading is within its budget'
} finally {
    foreach ($p in $started) { foreach ($x in $p.Sup, $p.App) { if (-not $x.HasExited) { $x.Kill() } } }
    $left = @(Get-CimInstance Win32_Process -Property ProcessId, ExecutablePath | Where-Object { $_.ExecutablePath -in $supExe, $appExe })
    foreach ($x in $left) { Stop-Process -Id $x.ProcessId -Force -ErrorAction SilentlyContinue }
}

if ($Out) { $result | ConvertTo-Json -Depth 8 | Set-Content -Path $Out }
Write-Output "measure-native: done (data folder $data)"
