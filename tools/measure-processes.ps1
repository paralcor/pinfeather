#requires -Version 7.0
<#
.SYNOPSIS
Read-only P4 sampling of an already running, explicitly isolated Pinfeather host.
.DESCRIPTION
Supply the launcher's PID, StartTime.ToFileTimeUtc(), full executable and --data-dir.
Use an existing dedicated local directory and an unused CSV outside it. Prepare
the scene manually before running the sampler. The CSV contains numeric observations
and sanitized reasons. The summary on stdout is JSON. An incomplete run fails.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateRange(1,2147483647)][int]$HostPid,
    [Parameter(Mandatory)][ValidateRange(1,[long]::MaxValue)][long]$HostCreatedFileTimeUtc,
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$DataDir,
    [Parameter(Mandatory)][ValidateSet('startup-stable','hidden-idle','panel-visible','after-100-copy-search','after-50-open-close')][string]$Scenario,
    [Parameter(Mandatory)][string]$OutputCsv,
    [ValidateRange(60,3600)][int]$DurationSeconds = 60
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if (-not ('PinfeatherP4' -as [type])) {
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

public sealed class PinfeatherP4 {
    [DllImport("shell32.dll", CharSet=CharSet.Unicode)]
    static extern IntPtr CommandLineToArgvW(string line, out int count);
    [DllImport("kernel32.dll")]
    static extern IntPtr LocalFree(IntPtr ptr);
    public static string[] Arguments(string line) {
        int count;
        var ptr = CommandLineToArgvW(line, out count);
        if (ptr == IntPtr.Zero) throw new InvalidOperationException();
        try {
            var args = new string[count];
            for (int i = 0; i < count; i++)
                args[i] = Marshal.PtrToStringUni(Marshal.ReadIntPtr(ptr, i * IntPtr.Size));
            return args;
        } finally { LocalFree(ptr); }
    }

    [StructLayout(LayoutKind.Sequential)]
    struct Counters {
        public uint Size, Faults;
        public UIntPtr PeakWorkingSet, WorkingSet, PeakPaged, Paged, PeakNonPaged,
            NonPaged, Pagefile, PeakPagefile, PrivateUsage;
    }
    [DllImport("kernel32.dll")]
    static extern SafeProcessHandle OpenProcess(uint access, bool inherit, int id);
    [DllImport("kernel32.dll")]
    static extern bool GetProcessTimes(SafeProcessHandle process, out long creation,
        out long exit, out long kernel, out long user);
    [DllImport("kernel32.dll")]
    static extern bool K32GetProcessMemoryInfo(SafeProcessHandle process, out Counters memory, uint size);
    [DllImport("kernel32.dll")]
    static extern uint WaitForSingleObject(SafeProcessHandle process, uint milliseconds);

    public long Created;
    public ulong WorkingSet64, PrivateMemorySize64;
    public static PinfeatherP4 Read(int id) {
        // QUERY_LIMITED_INFORMATION | SYNCHRONIZE. A PID lookup alone is not a stable identity.
        using (var process = OpenProcess(0x101000, false, id)) {
            long creation, exit, kernel, user;
            Counters memory;
            if (process.IsInvalid || !GetProcessTimes(process, out creation, out exit, out kernel, out user)
                || !K32GetProcessMemoryInfo(process, out memory, (uint)Marshal.SizeOf(typeof(Counters)))
                || WaitForSingleObject(process, 0) != 258) return null;
            return new PinfeatherP4 { Created = creation, WorkingSet64 = memory.WorkingSet.ToUInt64(),
                PrivateMemorySize64 = memory.PrivateUsage.ToUInt64() };
        }
    }
}
"@
}

function Get-P4Option([string[]]$Arguments, [string]$Flag) {
    $value = $null
    for ($i = 1; $i -lt $Arguments.Length; $i++) {
        $arg = $Arguments[$i]
        if ($arg -ceq $Flag) {
            if (++$i -ge $Arguments.Length) { throw 'missing_value' }
            $next = $Arguments[$i]
        } elseif ($arg.StartsWith("$Flag=", [StringComparison]::Ordinal)) {
            $next = $arg.Substring($Flag.Length + 1)
        } else { continue }
        if ($null -ne $value -or [string]::IsNullOrWhiteSpace($next)) { throw 'invalid_flag' }
        $value = if ($Flag -eq '--type') { $next } else { $next.TrimEnd('\','/') }
    }
    return $value
}

function Get-P4Sample($Scope, [object[]]$Inventory, [scriptblock]$ReadCounters) {
    $rows = [Collections.Generic.List[object]]::new()
    $issues = [Collections.Generic.List[object]]::new()
    $sample = [pscustomobject]@{ Rows=$rows; Issues=$issues; Total=$null }
    $byId = @{}
    $children = @{}
    $conflicts = @{}
    $rootId = $Scope.HostPid
    $pathComparer = [StringComparer]::OrdinalIgnoreCase
    $web = [IO.Path]::Combine($Scope.DataDir,'webview')
    $profiles = [Collections.Generic.HashSet[string]]::new([string[]]@($web, [IO.Path]::Combine($web,'EBWebView')), $pathComparer)

    foreach ($item in $Inventory) {
        $id = [int]$item.ProcessId
        if ($id -le 0) { continue }
        if ($byId.ContainsKey($id)) {
            $prior = $byId[$id]
            foreach ($field in 'ParentProcessId','CreationDate','Name','ExecutablePath','CommandLine') {
                if ($prior.$field -cne $item.$field) { $conflicts[$id] = $true }
            }
            continue
        }
        $byId[$id] = $item
        $parentId = [int]$item.ParentProcessId
        if (!$children.ContainsKey($parentId)) { $children[$parentId] = [Collections.Generic.List[int]]::new() }
        $children[$parentId].Add($id)
    }

    $todo = [Collections.Generic.Queue[int]]::new()
    $todo.Enqueue($rootId)
    $accepted = @{}
    $seen = @{}
    $browserId = $null
    $working = [decimal]0
    $privateBytes = [decimal]0
    while ($todo.Count) {
        $id = $todo.Dequeue()
        if ($seen.ContainsKey($id)) {
            $issues.Add(@{Pid=$id; Reason='parent_cycle'})
            continue
        }
        $seen[$id] = $true
        $reason = 'metadata_unavailable'
        try {
            $item = $byId[$id]
            if (!$item) { $reason = 'host_missing'; throw }
            if ($conflicts[$id]) { $reason = 'conflicting_pid'; throw }
            if ($null -eq $item.ParentProcessId -or $item.CreationDate -isnot [datetime] -or
                [string]::IsNullOrWhiteSpace($item.CommandLine) -or
                ![IO.Path]::IsPathFullyQualified([string]$item.ExecutablePath)) { throw }
            $parentId = [int]$item.ParentProcessId
            $argv = [PinfeatherP4]::Arguments($item.CommandLine)
            $reason = 'unverified_role'
            if ($id -eq $rootId) {
                $reason = 'host_scope_mismatch'
                if ($item.Name -ne 'pinfeather.exe' -or !$pathComparer.Equals($item.ExecutablePath,$Scope.Executable) -or
                    !$pathComparer.Equals((Get-P4Option $argv '--data-dir'),$Scope.DataDir) -or
                    $argv -contains '--capture-worker-v1') { throw }
                $role = 'host'
            } elseif ($pathComparer.Equals($item.ExecutablePath,$Scope.Executable) -and $parentId -eq $rootId) {
                if ($item.Name -ne 'pinfeather.exe') { throw }
                if ($argv.Length -eq 2 -and $argv[1] -ceq '--capture-worker-v1') { $role = 'worker' }
                elseif ($argv.Length -eq 2 -and $argv[1] -ceq '--auto-paste-observer-v1') { $role = 'observer' }
                elseif ($argv.Length -eq 2 -and $argv[1] -ceq '--auto-paste-event-diagnostic-v2') { $role = 'diagnostic' }
                elseif ($argv.Length -eq 7 -and $argv[1] -ceq '--webview-startup-guard-v1') { $role = 'startup-guard' }
                else { throw }
            } elseif ($item.Name -eq 'msedgewebview2.exe' -and
                [IO.Path]::GetFileName($item.ExecutablePath) -ieq 'msedgewebview2.exe') {
                $reason = 'webview_profile_mismatch'
                $directory = Get-P4Option $argv '--user-data-dir'
                $kind = Get-P4Option $argv '--type'
                if ($parentId -eq $rootId) {
                    if (!$profiles.Contains($directory) -or $kind -notin @($null,'browser') -or $null -ne $browserId) { throw }
                    $browserId = $id
                    $browserDirectory = $directory
                    $browserPath = $item.ExecutablePath
                    $role = 'browser'
                } else {
                    # Some WebView subprocesses omit the UDF. Require a verified browser ancestor.
                    if (!$browserId -or !$pathComparer.Equals($item.ExecutablePath,$browserPath) -or
                        $accepted[$parentId].Role -notin @('browser','utility','renderer','gpu','crashpad-handler') -or
                        ($directory -and !$pathComparer.Equals($directory,$browserDirectory))) { throw }
                    $reason = 'unknown_webview_role'
                    if ($kind -notin @('renderer','gpu-process','utility','crashpad-handler')) { throw }
                    $role = if ($kind -eq 'gpu-process') { 'gpu' } else { $kind }
                }
            } else { throw }

            $reason = 'counter_unavailable_or_exited'
            $memory = & $ReadCounters $id
            if (!$memory -or $null -eq $memory.WorkingSet64 -or $null -eq $memory.PrivateMemorySize64) { throw }
            $stamp = [long]$memory.Created
            $reason = 'identity_changed'
            # CIM DATETIME has microsecond resolution. Use the handle's full FILETIME for all other comparisons.
            $cim = $item.CreationDate.ToFileTimeUtc()
            if ($stamp -le 0 -or ($stamp - $stamp%10) -ne ($cim - $cim%10) -or
                ($id -eq $rootId -and $stamp -ne $Scope.HostCreatedFileTimeUtc)) { throw }
            $reason = 'parent_reused'
            if ($id -ne $rootId -and $stamp -lt $accepted[$parentId].Created) { throw }
            $entry = [pscustomobject]@{
                Pid=$id; PPid=$parentId; Created=$stamp; Role=$role
                WorkingSet64=[uint64]$memory.WorkingSet64; PrivateMemorySize64=[uint64]$memory.PrivateMemorySize64
            }
            $rows.Add($entry)
            $accepted[$id] = $entry
            $working += $entry.WorkingSet64
            $privateBytes += $entry.PrivateMemorySize64
            foreach ($nextId in $children[$id]) { $todo.Enqueue($nextId) }
        } catch {
            $issues.Add(@{Pid=$id; Reason=$reason})
            if ($id -eq $rootId) { return $sample }
        }
    }

    # A matching UDF alone is evidence of ambiguity, never authority to add a process.
    foreach ($id in $byId.Keys) {
        $item = $byId[$id]
        if ($seen.ContainsKey($id) -or $item.Name -ne 'msedgewebview2.exe') { continue }
        $detached = !$byId.ContainsKey([int]$item.ParentProcessId)
        try {
            if ($item.CommandLine) {
                $directory = Get-P4Option ([PinfeatherP4]::Arguments($item.CommandLine)) '--user-data-dir'
                if ($directory) { $detached = $profiles.Contains($directory) }
            }
        } catch { $detached = $true }
        if ($detached) { $issues.Add(@{Pid=$id; Reason='webview_origin_unknown'}) }
    }
    if (!$browserId) { $issues.Add(@{Pid=$rootId; Reason='browser_missing'}) }
    if (!$issues.Count) {
        $sample.Total = [pscustomobject]@{ WorkingSet64=$working; PrivateMemorySize64=$privateBytes; ProcessCount=$rows.Count }
    }
    return $sample
}

function Assert-P4Path([string]$Path, [switch]$NewFile) {
    if ($Path -notmatch '^[a-z]:\\[^:]+$' -or [IO.Path]::GetFullPath($Path) -cne $Path -or
        $Path.EndsWith('\') -or $Path -match '[ .](\\|$)') { throw 'canonical_local_path_required' }
    $current = if ($NewFile) { [IO.Path]::GetDirectoryName($Path) } else { $Path }
    while ($current) {
        if ([IO.File]::GetAttributes($current) -band [IO.FileAttributes]::ReparsePoint) { throw 'reparse_forbidden' }
        $current = [IO.Path]::GetDirectoryName($current)
    }
}

function Get-P4Inventory([int]$RootId) {
    # Collect command lines only for the two candidate images. Keep other rows
    # as topology only, so an unexpected descendant cannot silently disappear.
    $filter = "Name='pinfeather.exe' OR Name='msedgewebview2.exe' OR ProcessId=$RootId"
    $query = @{ClassName='Win32_Process'; OperationTimeoutSec=2; ErrorAction='Stop'}
    $fields = @('ProcessId','ParentProcessId','CreationDate','Name')
    Get-CimInstance @query -Filter $filter -Property ($fields + @('ExecutablePath','CommandLine'))
    Get-CimInstance @query -Filter "Name <> 'pinfeather.exe' AND Name <> 'msedgewebview2.exe' AND ProcessId <> $RootId" -Property $fields
}

function Get-P4Stats($Values) {
    $sorted = @($Values | Sort-Object)
    [pscustomobject]@{
        Median = ([decimal]$sorted[14] + [decimal]$sorted[15]) / 2
        Maximum = $sorted[-1]
    }
}

function Invoke-P4Measurement($Scope, [scriptblock]$Inventory, [scriptblock]$ReadCounters,
                              [scriptblock]$Elapsed, [scriptblock]$Wait) {
    $path = $Scope.OutputCsv
    Assert-P4Path $path -NewFile
    Assert-P4Path $Scope.Executable
    Assert-P4Path $Scope.DataDir
    $webDirectory = [IO.Path]::Combine($Scope.DataDir,'webview')
    Assert-P4Path $webDirectory
    $ebDirectory = [IO.Path]::Combine($webDirectory,'EBWebView')
    if (Test-Path -LiteralPath $ebDirectory) { Assert-P4Path $ebDirectory }
    if (![IO.Directory]::Exists($webDirectory) -or ![IO.File]::Exists($Scope.Executable) -or
        [IO.Path]::GetFileName($Scope.Executable) -ine 'pinfeather.exe' -or
        [IO.Path]::GetExtension($path) -ine '.csv' -or
        $path.StartsWith($Scope.DataDir + '\',[StringComparison]::OrdinalIgnoreCase)) { throw 'invalid_scope' }

    $scenarioName = $Scope.Scenario
    $duration = $Scope.DurationSeconds
    $stable = [Collections.Generic.List[object]]::new()
    $count = 0
    $reason = $null
    $writer = $null
    $file = [IO.File]::Open($path,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::Read)
    try {
        $writer = [IO.StreamWriter]::new($file,[Text.UTF8Encoding]::new($false))
        $writer.AutoFlush = $true
        $writer.WriteLine('Utc,ElapsedMs,Scenario,Kind,Pid,PPid,CreatedFileTimeUtc,Role,WorkingSet64,PrivateMemorySize64,ProcessCount,Reason')
        $start = & $Elapsed
        for ($second=0; $second -le $duration; $second++) {
            # Absolute monotonic deadlines avoid accumulating query and I/O time.
            $due = $second * 1000
            $delay = $due - ((& $Elapsed) - $start)
            if ($delay -gt 0) { & $Wait $delay }
            $ms = (& $Elapsed) - $start
            $prefix = [datetime]::UtcNow.ToString('o') + ",$ms,$scenarioName"
            if ($ms -lt $due -or $ms -ge $due + 1000) {
                $reason = 'missed_interval'
                $writer.WriteLine("$prefix,unknown,,,,,,,,$reason")
                break
            }
            if ($second -eq $duration) { break }
            try {
                $snapshot = @(& $Inventory $Scope.HostPid)
                $sample = Get-P4Sample $Scope $snapshot $ReadCounters
            } catch {
                $reason = 'inventory_unavailable'
                $writer.WriteLine("$prefix,unknown,,,,,,,,$reason")
                break
            }
            # CSV fields are exclusively numeric, fixed enums and UTC timestamps.
            foreach ($row in $sample.Rows) {
                $writer.WriteLine("$prefix,process,$($row.Pid),$($row.PPid),$($row.Created),$($row.Role),$($row.WorkingSet64),$($row.PrivateMemorySize64),,")
            }
            if ($sample.Issues.Count) {
                foreach ($issue in $sample.Issues) {
                    $writer.WriteLine("$prefix,unknown,$($issue.Pid),,,,,,,$($issue.Reason)")
                }
                $reason = $sample.Issues[0].Reason
                break
            }
            $sum = $sample.Total
            $writer.WriteLine("$prefix,total,,,,,$($sum.WorkingSet64),$($sum.PrivateMemorySize64),$($sum.ProcessCount),")
            $count++
            if ($second -ge $duration - 30) { $stable.Add($sum) }
        }
    } finally {
        if ($null -ne $writer) { $writer.Dispose() }
        $file.Dispose()
    }
    $summary = [ordered]@{
        Status='incomplete'; Reason=$reason; Scenario=$scenarioName; Samples=$count; ElapsedMs=$ms
        Last30=$null
        Limitations=@('Summed working sets can count shared pages repeatedly.',
            'Private bytes are not physical memory usage.',
            'A 1 s snapshot can miss short-lived workers and peaks.')
    }
    if (!$reason -and $count -eq $duration -and $stable.Count -eq 30) {
        $summary.Status = 'complete'
        $summary.Last30 = [ordered]@{
            WorkingSet64 = Get-P4Stats $stable.WorkingSet64
            PrivateMemorySize64 = Get-P4Stats $stable.PrivateMemorySize64
            ProcessCount = Get-P4Stats $stable.ProcessCount
        }
    }
    return [pscustomobject]$summary
}

# Dot-sourcing only exposes the functions for synthetic tests.
if ($MyInvocation.InvocationName -ne '.') {
    $options = @{
        HostPid=$HostPid; HostCreatedFileTimeUtc=$HostCreatedFileTimeUtc; Executable=$Executable
        DataDir=$DataDir; Scenario=$Scenario; OutputCsv=$OutputCsv; DurationSeconds=$DurationSeconds
    }
    $timer = [Diagnostics.Stopwatch]::StartNew()
    try {
        $report = Invoke-P4Measurement $options ${function:Get-P4Inventory} { param($Id) [PinfeatherP4]::Read($Id) } {
            $timer.ElapsedMilliseconds
        } { param($ms) [Threading.Thread]::Sleep([int]$ms) }
    } catch { throw 'P4 input validation or evidence writing failed.' }
    $report | ConvertTo-Json -Depth 5
    if ($report.Status -ne 'complete') { throw 'P4 sampling incomplete. Check the sanitized CSV.' }
}
