#requires -Version 7.0
param([Parameter(Mandatory)][string]$TestRoot)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# All observations are synthetic. Never launch the candidate or query real PIDs.
$root = Join-Path $TestRoot ("synthetic profile " + [guid]::NewGuid().ToString('N'))
$data = Join-Path $root 'data'
$profile = Join-Path $data 'webview'
$null = [IO.Directory]::CreateDirectory($profile)
$exe = Join-Path $root 'pinfeather.exe'
[IO.File]::WriteAllText($exe, 'synthetic fixture only')
$created = [DateTime]::Parse('2026-01-01T00:00:00Z').ToFileTimeUtc()
$scope = @{
    HostPid=101; HostCreatedFileTimeUtc=$created; Executable=$exe; DataDir=$data
    OutputCsv=(Join-Path $root 'raw.csv'); DurationSeconds=60; Scenario='hidden-idle'
}
. (Join-Path $PSScriptRoot 'measure-processes.ps1') @scope

function Assert-P4($Value, $Message) { if (!$Value) { throw $Message } }
function Test-P4Case($Name, [scriptblock]$Code) {
    & $Code
    Write-Output "PASS $Name"
}
function New-P4Fixture($Id,$Parent,$Image,$Arguments) {
    [pscustomobject]@{
        ProcessId=$Id; ParentProcessId=$Parent; Name=[IO.Path]::GetFileName($Image)
        ExecutablePath=$Image; CommandLine='"' + $Image + '" ' + $Arguments
        CreationDate=[DateTime]::FromFileTimeUtc($created + 10000*($Id-101))
    }
}
$browser = Join-Path $root 'msedgewebview2.exe'
function New-P4Tree {
    New-P4Fixture 101 99 $exe "--data-dir ""$data"" --start-paused"
    New-P4Fixture 102 101 $browser "--user-data-dir=""$profile\EBWebView"" --do-not-log=PRIVATE"
    New-P4Fixture 103 102 $browser '--type=renderer'
    New-P4Fixture 104 102 $browser '--type=gpu-process'
    New-P4Fixture 105 102 $browser "--type=utility --user-data-dir=""$profile\EBWebView"""
    New-P4Fixture 106 101 $exe '--capture-worker-v1'
}
$counters = {
    param($Id)
    [pscustomobject]@{ Created=$created + 10000*($Id-101); WorkingSet64=[long]$Id; PrivateMemorySize64=[long]$Id*2 }
}

Test-P4Case 'deduplicates a shared browser, records every role, excludes unrelated trees and never emits paths' {
    $tree = @(New-P4Tree)
    $tree += $tree[1]
    $tree += New-P4Fixture 201 98 $browser "--user-data-dir=""$profile-other"""
    $tree += New-P4Fixture 202 201 $browser '--type=renderer'
    $tree += New-P4Fixture 203 98 $exe '--capture-worker-v1'
    $sample = Get-P4Sample $scope $tree $counters
    Assert-P4 ($sample.Rows.Count -eq 6) 'wrong unique count'
    Assert-P4 ($sample.Issues.Count -eq 0) 'unrelated process invalidated sample'
    Assert-P4 ($sample.Total.WorkingSet64 -eq 621 -and $sample.Total.PrivateMemorySize64 -eq 1242) 'wrong sum'
    Assert-P4 ((($sample.Rows.Role | Sort-Object) -join ',') -eq 'browser,gpu,host,renderer,utility,worker') 'missing role'
    Assert-P4 (($sample | ConvertTo-Json -Depth 8) -notmatch 'PRIVATE"|synthetic profile|--data-dir|CommandLine|ExecutablePath') 'private metadata escaped'
}

Test-P4Case 'wrong root or reused PID never authorizes a new tree' {
    $other = $scope.Clone()
    $other.HostCreatedFileTimeUtc++
    $sample = Get-P4Sample $other @(New-P4Tree) $counters
    Assert-P4 ($null -eq $sample.Total -and !$sample.Rows.Count -and $sample.Issues[0].Pid -eq 101) 'root rebound'
    $reused = { param($Id)
        $m = & $counters $Id
        if ($Id -eq 102) { $m.Created += 100000 }
        $m
    }
    $sample = Get-P4Sample $scope @(New-P4Tree) $reused
    Assert-P4 ($null -eq $sample.Total -and $sample.Rows.Pid -notcontains 102) 'browser PID rebound'
}

Test-P4Case 'missing or conflicting identities and untrusted profiles suppress totals' {
    foreach ($change in @(
        { $tree[0].CommandLine = "app --data-dir ""$data-other""" },
        { $tree[1].CommandLine = "web --user-data-dir=""$profile-other""" },
        { $tree[1].CommandLine += " --user-data-dir=""$profile""" },
        { $tree[1].ParentProcessId = 99 },
        { $tree[2].CommandLine = $null },
        { $tree[2].CommandLine = "web --type=renderer --user-data-dir=""$profile-other""" },
        { $tree[2].CreationDate = $null },
        { $tree[2].ParentProcessId = 104 },
        { $tree[3].ParentProcessId = $null },
        { $tree[5].ExecutablePath = $browser },
        { $tree[5].CommandLine = 'app --capture-worker-v1 extra' }
    )) {
        $tree = @(New-P4Tree)
        & $change
        $sample = Get-P4Sample $scope $tree $counters
        Assert-P4 ($null -eq $sample.Total -and $sample.Issues.Count -gt 0) "accepted ambiguous sample $change"
    }
    $tree = @(New-P4Tree)
    $tree += New-P4Fixture 102 99 $browser '--type=renderer'
    $sample = Get-P4Sample $scope $tree $counters
    Assert-P4 ($null -eq $sample.Total) 'conflicting duplicate PID accepted'
}

Test-P4Case 'missing browser, orphan with matching profile, host exit and inaccessible worker are incomplete' {
    $tree = @(New-P4Tree)
    foreach ($bad in @(@($tree[0]),@($tree[1]),@($tree[1..5]),@())) {
        $sample = Get-P4Sample $scope $bad $counters
        Assert-P4 ($null -eq $sample.Total -and $sample.Issues.Count) 'missing process produced total'
    }
    $failed = { param($Id) if ($Id -eq 106) {throw 'PRIVATE'}; & $counters $Id }
    $sample = Get-P4Sample $scope $tree $failed
    Assert-P4 ($null -eq $sample.Total -and $sample.Issues.Pid -contains 106) 'worker error ignored'
    Assert-P4 (($sample | ConvertTo-Json -Depth 6) -notmatch 'PRIVATE"') 'exception detail leaked'
}


function Invoke-P4Synthetic($Options,[scriptblock]$Source={ New-P4Tree },[int]$Lag=0) {
    $clock = @{ms=0}
    $syntheticRead = {
        param($Id)
        $m = & $counters $Id
        if ($Id -eq 101) { $m.WorkingSet64 += $clock.ms / 1000 }
        $m
    }
    Invoke-P4Measurement $Options $Source $syntheticRead { $clock.ms } { param($ms) $clock.ms += $ms + $Lag }
}

Test-P4Case '60 one-second samples, raw UTC rows, last 30 medians, maxima, and no overwrite' {
    $result = Invoke-P4Synthetic $scope
    Assert-P4 ($result.Status -eq 'complete' -and $result.Samples -eq 60 -and $result.ElapsedMs -eq 60000) 'wrong sampling duration'
    Assert-P4 ($result.Last30.WorkingSet64.Median -eq 665.5 -and $result.Last30.WorkingSet64.Maximum -eq 680) 'median or max included warmup'
    Assert-P4 ($result.Last30.PrivateMemorySize64.Median -eq 1242 -and $result.Last30.ProcessCount.Maximum -eq 6) 'wrong stable totals'
    $raw = Import-Csv -LiteralPath $scope.OutputCsv
    Assert-P4 ($raw.Count -eq 420 -and $raw[0].Scenario -eq 'hidden-idle' -and $raw[0].Utc.EndsWith('Z')) 'missing raw rows'
    Assert-P4 ($raw[0].CreatedFileTimeUtc -eq "$created" -and $raw[-1].ElapsedMs -eq '59000') 'missing identity or timestamps'
    $original = [IO.File]::ReadAllText($scope.OutputCsv)
    Assert-P4 ($original -notmatch 'PRIVATE"|synthetic profile|--data-dir|CommandLine|ExecutablePath') 'raw observations leaked metadata'
    $caught = $false
    try { $null = Invoke-P4Synthetic $scope } catch { $caught = $true }
    Assert-P4 ($caught -and [IO.File]::ReadAllText($scope.OutputCsv) -ceq $original) 'existing evidence overwritten'
}

Test-P4Case 'early exit, failed inventory and missed deadline never publish a stable total' {
    foreach ($mode in 'exit','failure','overrun') {
        $opt = $scope.Clone()
        $opt.OutputCsv = Join-Path $root "$mode.csv"
        $source = {
            if ($mode -eq 'failure') { throw 'PRIVATE' }
            if ($mode -ne 'exit' -or $clock.ms -lt 1000) { New-P4Tree }
        }
        $lagMs = if ($mode -eq 'overrun') { 1200 } else { 0 }
        $result = Invoke-P4Synthetic $opt $source $lagMs
        Assert-P4 ($result.Status -eq 'incomplete' -and $null -eq $result.Last30 -and $result.Samples -lt 60) "accepted failure $mode"
        $raw = Import-Csv -LiteralPath $opt.OutputCsv
        Assert-P4 ($raw[-1].Kind -eq 'unknown' -and $raw[-1].Reason -and !$raw[-1].WorkingSet64) 'missing incomplete reason'
        Assert-P4 ([IO.File]::ReadAllText($opt.OutputCsv) -notmatch 'PRIVATE"') 'logged query exception'
    }
}

Test-P4Case 'output paths reject data, relative, alternate stream, or missing parents before sampling' {
    foreach ($badPath in @((Join-Path $data 'outside.csv'),'relative.csv',($scope.OutputCsv+':stream.csv'),(Join-Path $root 'absent\new.csv'))) {
        $opt = $scope.Clone()
        $opt.OutputCsv = $badPath
        $called = @{started=$false}
        $caught = $false
        try { $null = Invoke-P4Synthetic $opt { $called.started=$true } } catch { $caught=$true }
        Assert-P4 ($caught -and !$called.started) 'invalid output accepted'
    }
}


Test-P4Case 'orphan renderer and a second browser on the same profile cannot silently disappear' {
    foreach ($extra in @(
        (New-P4Fixture 204 999 $browser '--type=renderer'),
        (New-P4Fixture 204 99 $browser "--user-data-dir=""$profile"""),
        (New-P4Fixture 204 101 $browser "--user-data-dir=""$profile""")
    )) {
        $tree = @(New-P4Tree) + $extra
        $sample = Get-P4Sample $scope $tree $counters
        Assert-P4 ($null -eq $sample.Total -and $sample.Issues.Pid -contains 204) 'unknown WebView PID missing'
    }
}

Test-P4Case 'CIM inventory requests command lines only for candidate images' {
    $queries = [Collections.Generic.List[object]]::new()
    function Get-CimInstance {
        param($ClassName,$OperationTimeoutSec,$ErrorAction,$Filter,$Property)
        $queries.Add(@{ Filter=$Filter; Fields=$Property })
    }
    $null = Get-P4Inventory 101
    Assert-P4 ($queries.Count -eq 2 -and $queries[0].Fields -contains 'CommandLine' -and
        $queries[1].Fields -notcontains 'CommandLine' -and $queries[0].Filter -match 'ProcessId=101') 'too broad metadata request'
}
