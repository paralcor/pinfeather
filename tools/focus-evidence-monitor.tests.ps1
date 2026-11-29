#requires -Version 7.0
param([Parameter(Mandatory)][string]$TestRoot,[string]$Node='C:\Program Files\nodejs\node.exe',[ValidateSet('all','publisher','loop')][string]$ReviewFixCase='all')
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
Import-Module (Join-Path $PSScriptRoot 'focus-evidence-monitor.psm1') -Force
$null=[IO.Directory]::CreateDirectory($TestRoot)
$results=[Collections.Generic.List[object]]::new()
function Check([string]$Name,[scriptblock]$Test) { & $Test;$results.Add(@{name=$Name;passed=$true});Write-Output ('PASS '+$Name) }
function Assert($Condition,[string]$Reason) { if (!$Condition) { throw $Reason } }
function Json([string]$Path,$Value) { [IO.File]::WriteAllText($Path,($Value|ConvertTo-Json -Depth 12 -Compress),[Text.UTF8Encoding]::new($false)) }
function Denied([scriptblock]$Action,[string]$Reason) { $rejected=$false;try { & $Action|Out-Null } catch { $rejected=$true };Assert $rejected $Reason }
$nodeInfo=[Diagnostics.ProcessStartInfo]::new($Node)
$nodeInfo.ArgumentList.Add('-e');$nodeInfo.ArgumentList.Add('process.stdin.resume()');$nodeInfo.UseShellExecute=$false;$nodeInfo.CreateNoWindow=$true;$nodeInfo.RedirectStandardInput=$true
$primary=[Diagnostics.Process]::Start($nodeInfo)
$null=$primary.Handle;$created=$primary.StartTime.ToFileTimeUtc();$own=[Diagnostics.Process]::GetCurrentProcess();$producerCreated=$own.StartTime.ToFileTimeUtc();$own.Dispose()
$events=[Collections.Generic.List[Threading.EventWaitHandle]]::new()
function Fixture([switch]$NoMonitor,[switch]$NoPage,[switch]$NoConsumed) {
    $root=Join-Path $TestRoot ([Guid]::NewGuid().ToString('N'));$null=[IO.Directory]::CreateDirectory($root)
    $expected=@{owner_session='synthetic-owner';round_id='synthetic-round';scope_sha256=('a'*64);candidate_sha256=('b'*64)}
    $now=[DateTimeOffset]::UtcNow.ToUnixTimeSeconds();$generation=[Guid]::NewGuid().ToString('N');$nonce=[Guid]::NewGuid().ToString('N')
    $grant=@{schema=4;mode='focus_evidence_no_send';monitor=@{producer_pid=$PID;producer_created=$producerCreated;max_age_ms=3000};timing=@{prepare_seconds=1800;active_seconds=270};global_cache_authorized=$true;cache_fields=@('ProcessId','RuntimeId','ControlType');session=@{schema=1;mode='no_send';owner_session=$expected.owner_session;round_id=$expected.round_id;scope_sha256=$expected.scope_sha256;candidate_sha256=$expected.candidate_sha256;profile_dir=(Join-Path $root 'profile');authorized=$true;prepare_ready=$false;authorization_source='offline synthetic only';issued_at=$now;expires_at=$now+200}}
    $receipt=@{schema=3;kind='focus_evidence_receipt';generation=$generation;owner_session=$expected.owner_session;round_id=$expected.round_id;scope_sha256=$expected.scope_sha256;candidate_sha256=$expected.candidate_sha256;owned_resources_closed=$false;authorizes_paste=$false;retry_allowed=$false;parent_pid=$primary.Id;parent_created=$created;nonce=$nonce;producer_pid=$PID;producer_created=$producerCreated}
    $binding=[ordered]@{};foreach ($key in @('owner_session','round_id','scope_sha256','candidate_sha256','parent_pid','parent_created','generation','nonce','producer_pid','producer_created')) {$binding[$key]=$receipt[$key]};$binding.expires_at=$now+200
    $event=[Threading.EventWaitHandle]::new($false,[Threading.EventResetMode]::ManualReset,('Local\PinfeatherFocusMonitor-'+$nonce));$events.Add($event)
    $state=New-FocusMonitorState $binding
    Json (Join-Path $root 'FOCUS-EVIDENCE-GRANT.json') $grant
    if(!$NoPage){Json (Join-Path $root 'FOCUS-EVIDENCE-PAGE.json') $receipt};if(!$NoConsumed){Json (Join-Path $root 'FOCUS-EVIDENCE-CONSUMED.json') $receipt}
    if(!$NoMonitor){$null=Publish-FocusMonitorState $state (Join-Path $root 'FOCUS-EVIDENCE-MONITOR.json') healthy}
    @{root=$root;expected=$expected;grant=$grant;receipt=$receipt;state=$state;event=$event}
}
function Ready($Fixture,[scriptblock]$Clock={[DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()}) { New-FocusEvidenceReady -Root $Fixture.root -Expected $Fixture.expected -Source 'offline synthetic user ready' -Clock $Clock }
try {
    if($ReviewFixCase -in @('all','publisher')) {
        Check 'production publisher removes only its failed attempt and blocks later allocation' {
            $f=Fixture;$path=Join-Path $f.root 'FOCUS-EVIDENCE-MONITOR.json'
            $historical=$path+'.historical.tmp';[IO.File]::WriteAllText($historical,'preserve prior evidence')
            $locked=[IO.File]::Open($path,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
            try {
                Denied {Publish-FocusMonitorState $f.state $path healthy -StopSignal {$null=$f.event.Set()}} 'persistent replace failure was accepted'
                $attempts=@([IO.Directory]::GetFiles($f.root,'FOCUS-EVIDENCE-MONITOR.json.*.tmp')|Where-Object {$_ -cne $historical})
                Assert ($attempts.Count -eq 0) 'failed production publication leaked its owned temp'
                $sequence=$f.state.Snapshot.sequence
                1..4|ForEach-Object {Denied {Publish-FocusMonitorState $f.state $path healthy -StopSignal {$null=$f.event.Set()}} 'fatal publication retried'}
                Assert ($f.state.Snapshot.sequence -eq $sequence -and $f.state.FailureLatched -and $f.event.WaitOne(0)) 'failed publication allocated again or revived'
            } finally {$locked.Dispose()}
            Assert ([IO.File]::ReadAllText($historical) -ceq 'preserve prior evidence') 'preexisting evidence was changed'
            Denied {Publish-FocusMonitorState $f.state $path healthy} 'recovered filesystem revived fatal producer'
        }
        Check 'production cleanup failure is sanitized sticky and allocation bounded' {
            $f=Fixture;$path=Join-Path $f.root 'FOCUS-EVIDENCE-MONITOR.json';$module=Get-Module 'focus-evidence-monitor'
            $stats=@{locked=$null;writes=0}
            $destinationLock=[IO.File]::Open($path,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
            & $module {param($stats)
                $script:cleanupStats=$stats;$script:cleanupOriginalWrite=${function:Write-FocusJsonNew}
                function script:Write-FocusJsonNew([string]$Path,$Value,[ref]$Created) {
                    $script:cleanupStats.writes++;& $script:cleanupOriginalWrite $Path $Value $Created
                    $script:cleanupStats.locked=[IO.File]::Open($Path,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
                }
            } $stats
            try {
                $failure='';try{$null=Publish-FocusMonitorState $f.state $path healthy -StopSignal {$null=$f.event.Set()}}catch{$failure=$_.Exception.Message}
                Assert ($failure -ceq 'monitor_temp_cleanup_failed') 'cleanup error was not bounded/sanitized'
                1..4|ForEach-Object {Denied {Publish-FocusMonitorState $f.state $path healthy -StopSignal {$null=$f.event.Set()}} 'cleanup failure retried'}
                Assert ($stats.writes -eq 1 -and $f.state.FailureLatched -and $f.event.WaitOne(0)) 'cleanup failure accumulated or revived'
                Assert (@([IO.Directory]::GetFiles($f.root,'FOCUS-EVIDENCE-MONITOR.json.*.tmp')).Count -eq 1) 'cleanup failure exceeded one owned artifact'
            } finally {
                if($stats.locked){$stats.locked.Dispose()};$destinationLock.Dispose()
                & $module {Set-Item Function:script:Write-FocusJsonNew $script:cleanupOriginalWrite}
            }
        }
    }
    if($ReviewFixCase -in @('all','loop')) {
        Check 'production loop bounds persistent replace failure while retaining live primary' {
            $loopInfo=[Diagnostics.ProcessStartInfo]::new($Node);$loopInfo.UseShellExecute=$false;$loopInfo.CreateNoWindow=$true;$loopInfo.RedirectStandardInput=$true
            $loopInfo.ArgumentList.Add('-e');$loopInfo.ArgumentList.Add('process.stdin.once("data",b=>{const fs=require("node:fs"),p=require("node:path"),root=b.toString();setTimeout(()=>{const r=JSON.parse(fs.readFileSync(p.join(root,"FOCUS-EVIDENCE-CONSUMED.json"),"utf8"));r.owned_resources_closed=true;fs.writeFileSync(p.join(root,"FOCUS-EVIDENCE-CLOSED.json"),JSON.stringify(r));process.exit(0)},2300)});setTimeout(()=>process.exit(9),10000)')
            $loopPrimary=[Diagnostics.Process]::Start($loopInfo);$null=$loopPrimary.Handle;$loopCreated=$loopPrimary.StartTime.ToFileTimeUtc()
            $primaryOwner=$loopPrimary.SafeHandle
            $f=Fixture -NoMonitor;$f.receipt.parent_pid=$loopPrimary.Id;$f.receipt.parent_created=$loopCreated
            Json (Join-Path $f.root 'FOCUS-EVIDENCE-CONSUMED.json') $f.receipt;Json (Join-Path $f.root 'FOCUS-EVIDENCE-PAGE.json') $f.receipt
            $path=Join-Path $f.root 'FOCUS-EVIDENCE-MONITOR.json'
            $stats=@{writes=0;live_failures=0;locked=$null;handle_at_exit=$false}
            $module=Get-Module 'focus-evidence-monitor'
            # Wrap only the existing file-write boundary, and use a real Windows sharing failure in File.Replace.
            & $module {param($stats,$path,$primary)
                $script:reviewStats=$stats;$script:reviewPath=$path;$script:reviewPrimary=$primary
                $script:reviewOriginalWrite=${function:Write-FocusJsonNew}
                function script:Write-FocusJsonNew([string]$Path,$Value,[ref]$Created) {
                    $script:reviewStats.writes++
                    if($script:reviewStats.writes -eq 2){$script:reviewStats.locked=[IO.File]::Open($script:reviewPath,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)}
                    if($script:reviewStats.locked -and !$script:reviewPrimary.HasExited){$script:reviewStats.live_failures++}
                    & $script:reviewOriginalWrite $Path $Value $Created
                }
            } $stats $path $loopPrimary
            try {
                $loopPrimary.StandardInput.Write($f.root);$loopPrimary.StandardInput.Flush()
                $result=Invoke-FocusEvidenceMonitor -Primary $loopPrimary -Root $f.root -Expected $f.expected -FinalInventory {
                    $stats.handle_at_exit=$loopPrimary.HasExited -and $loopPrimary.Handle -ne [IntPtr]::Zero
                    @{status='confirmed_count';count=0;error_type=''}
                }
            } finally {
                if($stats.locked){$stats.locked.Dispose()}
                & $module {Set-Item Function:script:Write-FocusJsonNew $script:reviewOriginalWrite}
            }
            $attempts=@([IO.Directory]::GetFiles($f.root,'FOCUS-EVIDENCE-MONITOR.json.*.tmp'))
            Assert ($stats.live_failures -ge 1) 'failure did not occur while synthetic primary was held live'
            Assert ($stats.writes -eq 2 -and $attempts.Count -eq 0) ('unbounded real publication attempts/temp files: '+$stats.writes+'/'+$attempts.Count)
            Assert ($result.monitor_failed -and $result.primary_exited -and $result.primary_exit_code -eq 0 -and $result.held_primary_handle_until_exit -and $f.event.WaitOne(0)) 'fatal outcome or retained ownership was lost'
            Assert $primaryOwner.IsClosed 'primary owner handle was not disposed after exit'
            Json (Join-Path $f.root 'PUBLICATION-BOUNDS.json') @{actual_writes=$stats.writes;failures_while_primary_live=$stats.live_failures;owned_temps_remaining=$attempts.Count;primary_handle_closed_after_exit=$primaryOwner.IsClosed;stop_sticky=$f.event.WaitOne(0);monitor_failed=$result.monitor_failed}
        }
    }
    if($ReviewFixCase -ne 'all'){return}
    Check 'actual writer healthy and duplicate CreateNew' {
        $f=Fixture;$ready=Ready $f;Assert ($ready.schema -eq 3 -and $ready.monitor_sequence -eq 1) 'wrong ready version/binding';Denied {Ready $f} 'duplicate ready accepted'
    }
    Check 'actual READY command entry writes only synthetic authorization' {
        $f=Fixture
        & (Join-Path $PSHOME 'pwsh.exe') -NoProfile -NonInteractive -File (Join-Path $PSScriptRoot 'focus-evidence-ready.ps1') -Root $f.root -OwnerSession $f.expected.owner_session -RoundId $f.expected.round_id -ScopeSha256 $f.expected.scope_sha256 -CandidateSha256 $f.expected.candidate_sha256 -ReadinessSource 'offline synthetic CLI' | Out-Null
        Assert ($LASTEXITCODE -eq 0 -and [IO.File]::Exists((Join-Path $f.root 'FOCUS-EVIDENCE-READY.json'))) 'READY command entry failed'
    }
    foreach($case in @('missing','failed','starting','closed','stale','future','generation','nonce','parent_pid','parent_created','producer_pid','producer_created','owner_session','round_id','scope_sha256','candidate_sha256','zero_sequence','boolean_sequence','extra','malformed','duplicate_field','oversized','error','wrong_grant_version','expired','grant_monitor','page_binding','no_page','no_consumed','stop','dead_producer','reused_parent','closed_receipt','grant_schema_string','grant_timing_string','grant_fields_string','snapshot_schema_string','snapshot_parent_string','receipt_producer_string')) {
        Check ('actual writer denies '+$case) {
            $f=Fixture -NoMonitor:($case -eq 'missing') -NoPage:($case -eq 'no_page') -NoConsumed:($case -eq 'no_consumed')
            $path=Join-Path $f.root 'FOCUS-EVIDENCE-MONITOR.json';$value=$f.state.Snapshot
            switch($case) {
                'failed' {$null=Publish-FocusMonitorState $f.state $path failed -Stage receipt_read -Category query_failed -ExceptionType ([InvalidOperationException]) -StopSignal {$null=$f.event.Set()}}
                'starting' {$value.status='starting';Json $path $value}
                'closed' {$null=Publish-FocusMonitorState $f.state $path closed}
                'stale' {$value.updated_ms-=4000;Json $path $value}
                'future' {$value.updated_ms+=10000;Json $path $value}
                'zero_sequence' {$value.sequence=0;Json $path $value}
                'boolean_sequence' {$value.sequence=$true;Json $path $value}
                'extra' {$value.extra=$true;Json $path $value}
                'malformed' {[IO.File]::WriteAllText($path,'{')}
                'duplicate_field' {[IO.File]::WriteAllText($path,'{"schema":1,"schema":1}')}
                'oversized' {[IO.File]::WriteAllText($path,(' '*8193))}
                'error' {$value.error_category='query_failed';Json $path $value}
                'wrong_grant_version' {$f.grant.schema=3;Json (Join-Path $f.root 'FOCUS-EVIDENCE-GRANT.json') $f.grant}
                'expired' {$f.grant.session.expires_at=1;Json (Join-Path $f.root 'FOCUS-EVIDENCE-GRANT.json') $f.grant}
                'grant_monitor' {$f.grant.monitor.producer_created++;Json (Join-Path $f.root 'FOCUS-EVIDENCE-GRANT.json') $f.grant}
                'page_binding' {$f.receipt.generation='c'*32;Json (Join-Path $f.root 'FOCUS-EVIDENCE-PAGE.json') $f.receipt}
                'stop' {$null=$f.event.Set()}
                'dead_producer' {$f.grant.monitor.producer_pid=[int]::MaxValue;$f.receipt.producer_pid=[int]::MaxValue;Json (Join-Path $f.root 'FOCUS-EVIDENCE-GRANT.json') $f.grant;Json (Join-Path $f.root 'FOCUS-EVIDENCE-PAGE.json') $f.receipt;Json (Join-Path $f.root 'FOCUS-EVIDENCE-CONSUMED.json') $f.receipt}
                'reused_parent' {$f.receipt.parent_created++;Json (Join-Path $f.root 'FOCUS-EVIDENCE-PAGE.json') $f.receipt;Json (Join-Path $f.root 'FOCUS-EVIDENCE-CONSUMED.json') $f.receipt}
                'closed_receipt' {Json (Join-Path $f.root 'FOCUS-EVIDENCE-CLOSED.json') @{closed=$true}}
                'grant_schema_string' {$f.grant.schema='4';Json (Join-Path $f.root 'FOCUS-EVIDENCE-GRANT.json') $f.grant}
                'grant_timing_string' {$f.grant.timing.prepare_seconds='1800';Json (Join-Path $f.root 'FOCUS-EVIDENCE-GRANT.json') $f.grant}
                'grant_fields_string' {$f.grant.cache_fields='ProcessId,RuntimeId,ControlType';Json (Join-Path $f.root 'FOCUS-EVIDENCE-GRANT.json') $f.grant}
                'snapshot_schema_string' {$value.schema='1';Json $path $value}
                'snapshot_parent_string' {$value.parent_pid=[string]$value.parent_pid;Json $path $value}
                'receipt_producer_string' {$f.receipt.producer_pid=[string]$f.receipt.producer_pid;Json (Join-Path $f.root 'FOCUS-EVIDENCE-PAGE.json') $f.receipt;Json (Join-Path $f.root 'FOCUS-EVIDENCE-CONSUMED.json') $f.receipt}
                default {if($case -notin @('missing','no_page','no_consumed')) {$value[$case]=if($case.EndsWith('pid') -or $case.EndsWith('created')){1}else{'wrong'};Json $path $value}}
            }
            Denied {Ready $f} ('accepted '+$case)
            Assert (![IO.File]::Exists((Join-Path $f.root 'FOCUS-EVIDENCE-READY.json'))) ('READY was created for '+$case)
        }
    }
    Check 'fatal latch survives healthy heartbeat without leaking exception payload' {
        $f=Fixture;$path=Join-Path $f.root 'FOCUS-EVIDENCE-MONITOR.json'
        $null=Publish-FocusMonitorState $f.state $path failed -Stage receipt_read -Category query_failed -ExceptionType ([InvalidOperationException]) -StopSignal {$null=$f.event.Set()}
        $null=Publish-FocusMonitorState $f.state $path healthy -StopSignal {$null=$f.event.Set()}
        $value=Get-Content -LiteralPath $path -Raw|ConvertFrom-Json
        Assert ($value.status -eq 'failed' -and $value.sequence -eq 3 -and $value.error_type -eq 'System.InvalidOperationException' -and $f.event.WaitOne(0)) 'fatal recovered'
        Denied {Ready $f} 'post-fatal ready accepted'
    }
    Check 'future replay regression between writer reads is denied' {
        $f=Fixture;$script:clockReads=0;$path=Join-Path $f.root 'FOCUS-EVIDENCE-MONITOR.json';$null=Publish-FocusMonitorState $f.state $path healthy
        Denied {Ready $f { $script:clockReads++;if($script:clockReads -eq 2){$f.state.Snapshot.sequence=1;Json $path $f.state.Snapshot};[DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() }} 'replay accepted'
    }
    Check 'closed epoch cannot restart' {
        $f=Fixture;$path=Join-Path $f.root 'FOCUS-EVIDENCE-MONITOR.json';$null=Publish-FocusMonitorState $f.state $path closed;Denied {Publish-FocusMonitorState $f.state $path healthy} 'closed epoch restarted'
    }
    Check 'query failure metadata unknown confirmed exit and confirmed zero stay distinct' {
        $query=Get-FocusFinalInventory -Query {throw [InvalidOperationException]::new('synthetic private payload')} -Classify {'unrelated'}
        Assert ($query.status -eq 'query_failed' -and $null -eq $query.count) 'query failure became zero'
        $query=Get-FocusFinalInventory -Query {Write-Error 'synthetic query failure'} -Classify {'unrelated'}
        Assert ($query.status -eq 'query_failed' -and $null -eq $query.count) 'nonterminating query failure became zero'
        foreach($field in @('CommandLine','CreationDate')) {
            $row=@{Name='msedgewebview2.exe';ProcessId=7;CreationDate=[DateTime]::UtcNow;CommandLine='synthetic-profile';ExecutablePath='synthetic'};$row[$field]=$null
            $unknown=Get-FocusFinalInventory -Query {$row} -Classify {param($r) Get-FocusScopedProcessClass $r 'synthetic-candidate' 'synthetic-profile'}
            Assert ($unknown.status -eq 'metadata_unknown' -and $null -eq $unknown.count) ($field+' became healthy zero')
        }
        $exited=Get-FocusFinalInventory -Query {@{Name=$null}} -Classify {param($r) Get-FocusScopedProcessClass $r '' '' -ConfirmExited {$true}}
        $zero=Get-FocusFinalInventory -Query {@()} -Classify {'owned'}
        Assert ($exited.status -eq 'confirmed_count' -and $exited.count -eq 0 -and $zero.status -eq 'confirmed_count' -and $zero.count -eq 0) 'confirmed exit/zero wrong'
    }
    Check 'real producer process death cannot write readiness' {
        $f=Fixture
        $dead=[Diagnostics.Process]::Start($nodeInfo);$null=$dead.Handle;$deadCreated=$dead.StartTime.ToFileTimeUtc();$deadId=$dead.Id;$dead.StandardInput.Close();$dead.WaitForExit();$dead.Dispose()
        $f.grant.monitor.producer_pid=$deadId;$f.grant.monitor.producer_created=$deadCreated;$f.receipt.producer_pid=$deadId;$f.receipt.producer_created=$deadCreated
        Json (Join-Path $f.root 'FOCUS-EVIDENCE-GRANT.json') $f.grant;Json (Join-Path $f.root 'FOCUS-EVIDENCE-PAGE.json') $f.receipt;Json (Join-Path $f.root 'FOCUS-EVIDENCE-CONSUMED.json') $f.receipt
        Denied {Ready $f} 'dead producer accepted'
    }
    foreach($fault in @('none','malformed_page','final_query_failed','bootstrap_grant')) {
        Check ('real monitor loop retains primary through '+$fault) {
            $loopInfo=[Diagnostics.ProcessStartInfo]::new($Node);$loopInfo.UseShellExecute=$false;$loopInfo.CreateNoWindow=$true;$loopInfo.RedirectStandardInput=$true
            $loopInfo.ArgumentList.Add('-e');$loopInfo.ArgumentList.Add('let root="";process.stdin.once("data",b=>{root=b.toString();const fs=require("node:fs"),path=require("node:path"),p=path.join(root,"FOCUS-EVIDENCE-MONITOR.json");const t=setInterval(()=>{try{const s=JSON.parse(fs.readFileSync(p,"utf8"));if(s.status==="healthy"||s.status==="failed"){const r=fs.readFileSync(path.join(root,"FOCUS-EVIDENCE-CONSUMED.json"),"utf8").replace("\"owned_resources_closed\":false","\"owned_resources_closed\":true");fs.writeFileSync(path.join(root,"FOCUS-EVIDENCE-CLOSED.json"),r);clearInterval(t);process.stdin.destroy();process.exit(0)}}catch{}},15)});setTimeout(()=>process.exit(9),10000)')
            $loopPrimary=[Diagnostics.Process]::Start($loopInfo);$null=$loopPrimary.Handle;$loopCreated=$loopPrimary.StartTime.ToFileTimeUtc()
            $f=Fixture -NoMonitor;$f.receipt.parent_pid=$loopPrimary.Id;$f.receipt.parent_created=$loopCreated
            Json (Join-Path $f.root 'FOCUS-EVIDENCE-CONSUMED.json') $f.receipt;Json (Join-Path $f.root 'FOCUS-EVIDENCE-PAGE.json') $f.receipt
            if($fault -eq 'malformed_page'){[IO.File]::WriteAllText((Join-Path $f.root 'FOCUS-EVIDENCE-PAGE.json'),'{')}
            if($fault -eq 'bootstrap_grant'){[IO.File]::WriteAllText((Join-Path $f.root 'FOCUS-EVIDENCE-GRANT.json'),'{')}
            $loopPrimary.StandardInput.Write($f.root);$loopPrimary.StandardInput.Flush()
            $script:handleObservedAtExit=$false
            $result=Invoke-FocusEvidenceMonitor -Primary $loopPrimary -Root $f.root -Expected $f.expected -FinalInventory {
                $script:handleObservedAtExit=$loopPrimary.HasExited -and $loopPrimary.Handle -ne [IntPtr]::Zero
                if($fault -eq 'final_query_failed'){@{status='query_failed';count=$null;error_type='System.InvalidOperationException'}}else{@{status='confirmed_count';count=0;error_type=''}}
            }
            Assert ($result.primary_exited -and $result.primary_exit_code -eq 0 -and $result.held_primary_handle_until_exit -and ($script:handleObservedAtExit -or $fault -eq 'bootstrap_grant')) 'primary ownership not retained'
            Assert ($result.monitor_failed -eq ($fault -ne 'none')) 'monitor failure classification changed'
            $snapshot=Get-Content -LiteralPath (Join-Path $f.root 'FOCUS-EVIDENCE-MONITOR.json') -Raw|ConvertFrom-Json
            Assert ($snapshot.status -eq $(if($fault -eq 'none'){'closed'}else{'failed'})) 'terminal monitor status incorrect'
            if($fault -ne 'bootstrap_grant'){Assert $f.event.WaitOne(0) 'stop was not sticky at monitor exit'}
        }
    }
    $results|ConvertTo-Json -Depth 5|Set-Content -LiteralPath (Join-Path $TestRoot 'RESULTS.json') -Encoding utf8
    Write-Output ('Passed '+$results.Count+' real module/writer checks; only synthetic Node and private event handles were used.')
} finally {foreach($event in $events){$event.Dispose()};$primary.StandardInput.Close();$primary.WaitForExit();$primary.Dispose()}
