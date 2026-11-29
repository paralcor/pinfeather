#requires -Version 7.0
param([Parameter(Mandatory)][string]$TestRoot,[string]$Node='C:\Program Files\nodejs\node.exe',[string]$RustFixture)
$ErrorActionPreference='Stop';Set-StrictMode -Version Latest
Import-Module (Join-Path $PSScriptRoot 'focus-evidence-monitor.psm1') -Force
$null=[IO.Directory]::CreateDirectory($TestRoot);$cases=[Collections.Generic.List[object]]::new()
function Assert($v,$reason){if(!$v){throw $reason}}
function Json($path,$v){[IO.File]::WriteAllText($path,($v|ConvertTo-Json -Depth 16 -Compress),[Text.UTF8Encoding]::new($false))}
function Fixture {
 param([switch]$NoConsumed)
 $root=Join-Path $TestRoot ([Guid]::NewGuid().ToString('N'));$null=[IO.Directory]::CreateDirectory($root)
 $expected=@{owner_session='synthetic-owner';round_id='synthetic-round';scope_sha256=('a'*64);candidate_sha256=('b'*64)}
 $g=@{monitor=@{producer_pid=111;producer_created=134000000000000111L}}
 $closed=@{schema=3;kind='focus_evidence_receipt';generation=('c'*32);nonce=('d'*32);parent_pid=222;parent_created=134000000000000222L;producer_pid=$g.monitor.producer_pid;producer_created=$g.monitor.producer_created;owned_resources_closed=$true;authorizes_paste=$false;retry_allowed=$false}
 foreach($k in $expected.Keys){$closed[$k]=$expected[$k]}
 $report=@{schema=1;kind='focus_evidence_result';authorizes_paste=$false;result=@{phase='closed';outcome='observed_no_send';resources_closed=$true;focus_evidence=@{result='recorded';initial_match=$true;equal=$true;different=$false;unavailable=$false;equal_after_different=$false;product=$true;other=$false;unknown_pid=$false;quality='complete_local';coverage='not_proven';pairing='unpaired';authorizes_paste=$false};cleanup=@{terminal='closed_confirmed';owned_resources_closed=$true;subscription_cleanup='confirmed'}}}
 foreach($k in @('owner_session','round_id','scope_sha256','candidate_sha256','generation','nonce','parent_pid','parent_created','producer_pid','producer_created')){$report[$k]=$closed[$k]}
 $page=$closed.Clone();$page.owned_resources_closed=$false;Json (Join-Path $root 'FOCUS-EVIDENCE-PAGE.json') $page
 if(!$NoConsumed){Json (Join-Path $root 'FOCUS-EVIDENCE-CONSUMED.json') $page}
 @{root=$root;expected=$expected;grant=$g;closed=$closed;report=$report;path=(Join-Path $root 'FOCUS-EVIDENCE-RESULT.json')}
}
function Assess($f,$process=$true){Get-FocusEvidenceAssessment -Root $f.root -Expected $f.expected -Grant $f.grant -ClosedReceipt $f.closed -ProcessChecksPassed $process}
function Check($name,[scriptblock]$test){& $test;$cases.Add(@{name=$name;passed=$true});Write-Output ('PASS '+$name)}
Check 'callback_trace_never_promotes_refusal_missing_result_or_paste' {
 $f=Fixture;$f.report.result.outcome='refused';Json $f.path $f.report
 $tracePath=Join-Path $f.root 'FOCUS-EVIDENCE-CALLBACK-TRACE.json'
 $before=Assess $f
 foreach($trace in @(@{schema=1;generation=('e'*32);authorizes_paste=$true;trace=@{quality='complete_local';coverage='proven';pairing='paired'}},'malformed')){
  Json $tracePath $trace;$a=Assess $f
  Assert (!$a.observation_checks_passed -and !$a.authorizes_paste -and !$a.p1_accepted -and $a.reason -ceq $before.reason) 'optional or stale trace promoted primary refusal'
 }
 $missing=Fixture;Json (Join-Path $missing.root 'FOCUS-EVIDENCE-CALLBACK-TRACE.json') @{authorizes_paste=$true}
 $a=Assess $missing;Assert (!$a.observation_checks_passed -and !$a.authorizes_paste -and !$a.p1_accepted) 'trace replaced missing terminal result'
}
Check 'closed_exit0_cannot_promote_capture_failure' {
 $f=Fixture;$f.report.result.outcome='capture_failed';Json $f.path $f.report;$a=Assess $f
 Assert (!$a.observation_checks_passed -and $a.status -ceq 'not_passed' -and $a.reason -ceq 'native_outcome_not_observed') 'resource success promoted capture failure'
}
Check 'matching_complete_observation_passes_without_paste_or_P1_authority' {
 $f=Fixture;Json $f.path $f.report;$a=Assess $f
 Assert ($a.observation_checks_passed -and $a.status -ceq 'passed' -and !$a.p1_accepted -and !$a.authorizes_paste) 'clean observation lost or promoted authority'
}
foreach($outcome in @('refused','cancelled','timeout','hotkey_failed','gui_failed','protocol_error','cleanup_failed',$null)){
 Check ('native_outcome_'+[string]$outcome) {$f=Fixture;$f.report.result.outcome=$outcome;Json $f.path $f.report;Assert (!(Assess $f).observation_checks_passed) 'native failure promoted'}
}
foreach($change in @('unknown','failed','not_started','unavailable','initial_match','quality','subscription','cleanup','retained')){
 Check ('inner_'+$change) {
  $f=Fixture
  switch($change){
   {$_ -in @('unknown','failed','not_started')} {$f.report.result.focus_evidence.result=$change;$f.report.result.focus_evidence.quality='unknown'}
   'unavailable' {$f.report.result.focus_evidence.unavailable=$true}
   'initial_match' {$f.report.result.focus_evidence.initial_match=$false}
   'quality' {$f.report.result.focus_evidence.quality='unknown'}
   'subscription' {$f.report.result.cleanup.subscription_cleanup='unconfirmed'}
   'cleanup' {$f.report.result.cleanup.owned_resources_closed=$false;$f.report.result.cleanup.terminal='retained_blocked'}
   'retained' {$f.report.result.phase='retained_blocked';$f.report.result.resources_closed=$false}
  }
  Json $f.path $f.report;Assert (!(Assess $f).observation_checks_passed) 'inner invalidity hidden by clean process exit'
 }
}
foreach($key in @('owner_session','round_id','scope_sha256','candidate_sha256','generation','nonce','parent_pid','parent_created','producer_pid','producer_created')){
 Check ('binding_'+$key) {$f=Fixture;$f.report[$key]=if($f.report[$key] -is [string]){'wrong'}else{987654};Json $f.path $f.report;$a=Assess $f;Assert (!$a.observation_checks_passed -and $a.status -ceq 'unknown') 'wrong instance report admitted'}
}
foreach($change in @('schema_bool','kind_bool','extra','authority','type_bool','field_missing','legacy_failure','legacy_overflow','legacy_pending','duplicate','oversized','truncated','missing')){
 Check ('malformed_'+$change) {
  $f=Fixture
  switch($change){
   'schema_bool' {$f.report.schema=$true}
   'kind_bool' {$f.report.kind=$true}
   'extra' {$f.report.extra='private-title'}
   'authority' {$f.report.authorizes_paste=$true}
   'type_bool' {$f.report.parent_created=$true}
   'field_missing' {$f.report.result.focus_evidence.Remove('quality')}
   'legacy_failure' {$f.report=@{lifecycle='completed';operation_ready=$true;first_failure='different_control';overflow=$false;pending=0;cleanup=$true}}
   'legacy_overflow' {$f.report=@{lifecycle='completed';operation_ready=$true;first_failure='none';overflow=$true;pending=0;cleanup=$true}}
   'legacy_pending' {$f.report=@{lifecycle='completed';operation_ready=$true;first_failure='none';overflow=$false;pending=1;cleanup=$true}}
  }
  if($change -eq 'duplicate'){[IO.File]::WriteAllText($f.path,'{"schema":1,"schema":1}')}
  elseif($change -eq 'oversized'){[IO.File]::WriteAllText($f.path,('x'*8193))}
  elseif($change -eq 'truncated'){[IO.File]::WriteAllText($f.path,'{"schema":')}
  elseif($change -ne 'missing'){Json $f.path $f.report}
  $a=Assess $f;Assert (!$a.observation_checks_passed -and $a.status -ceq 'unknown' -and !$a.p1_accepted -and !$a.authorizes_paste) 'malformed or legacy report promoted'
 }
}
Check 'process_failure_cannot_pass_with_good_terminal_report' {$f=Fixture;Json $f.path $f.report;Assert (!(Assess $f $false).observation_checks_passed) 'process failure discarded'}
Check 'untyped_process_boolean_cannot_authorize_assessment' {$f=Fixture;Json $f.path $f.report;Assert (!(Assess $f 1).observation_checks_passed) 'numeric process status coerced'}
Check 'final_page_instance_mismatch_cannot_pass' {$f=Fixture;Json $f.path $f.report;$page=$f.closed.Clone();$page.owned_resources_closed=$false;$page.nonce='e'*32;Json (Join-Path $f.root 'FOCUS-EVIDENCE-PAGE.json') $page;$a=Assess $f;Assert (!$a.observation_checks_passed -and $a.status -ceq 'unknown') 'final PAGE mismatch ignored'}
Check 'missing_consumption_cannot_pass' {$f=Fixture -NoConsumed;Json $f.path $f.report;$a=Assess $f;Assert (!$a.observation_checks_passed -and $a.status -ceq 'unknown') 'missing final CONSUMED ignored'}
foreach($mode in @('observed_no_send','capture_failed','unknown','missing','inventory_failed')){
 Check ('actual_monitor_'+$mode) {
  $f=Fixture;$event=$null;$primary=$null;$monitorStarted=$false
  $code=@'
const fs=require('fs'),path=require('path');let text='',started=false;
process.stdin.on('data',b=>{text+=b;if(!text.includes('\n')||started)return;started=true;const p=JSON.parse(text);const end=Date.now()+10000;const timer=setInterval(()=>{try{const m=JSON.parse(fs.readFileSync(path.join(p.root,'FOCUS-EVIDENCE-MONITOR.json'),'utf8'));if(m.status==='healthy'){fs.writeFileSync(path.join(p.root,'FOCUS-EVIDENCE-CLOSED.json'),p.closed);if(p.result!==null)fs.writeFileSync(path.join(p.root,'FOCUS-EVIDENCE-RESULT.json'),p.result);clearInterval(timer);process.exit(0);}}catch{}if(Date.now()>end){clearInterval(timer);process.exit(7);}},5);});process.stdin.on('end',()=>{if(!started)process.exit(7);});
'@
  try {
   $info=[Diagnostics.ProcessStartInfo]::new($Node);$info.UseShellExecute=$false;$info.CreateNoWindow=$true;$info.RedirectStandardInput=$true;$info.ArgumentList.Add('-e');$info.ArgumentList.Add($code)
   $primary=[Diagnostics.Process]::Start($info);$null=$primary.Handle;$handle=$primary.SafeHandle
   $own=[Diagnostics.Process]::GetCurrentProcess();try{$producerCreated=$own.StartTime.ToFileTimeUtc()}finally{$own.Dispose()}
   $f.closed.parent_pid=$primary.Id;$f.closed.parent_created=$primary.StartTime.ToFileTimeUtc();$f.closed.producer_pid=$PID;$f.closed.producer_created=$producerCreated
   $f.closed.nonce=[Guid]::NewGuid().ToString('N')
   foreach($k in @('parent_pid','parent_created','producer_pid','producer_created','nonce')){$f.report[$k]=$f.closed[$k]}
   $page=@{};foreach($k in $f.closed.Keys){$page[$k]=$f.closed[$k]};$page.owned_resources_closed=$false
   $now=[DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
   $g=@{schema=4;mode='focus_evidence_no_send';monitor=@{producer_pid=$PID;producer_created=$producerCreated;max_age_ms=3000};timing=@{prepare_seconds=1800;active_seconds=270};global_cache_authorized=$true;cache_fields=@('ProcessId','RuntimeId','ControlType');session=@{schema=1;mode='no_send';profile_dir=(Join-Path $f.root 'profile');authorized=$true;prepare_ready=$false;authorization_source='synthetic monitor assessment only';issued_at=$now;expires_at=$now+1800}}
   foreach($k in $f.expected.Keys){$g.session[$k]=$f.expected[$k]}
   Json (Join-Path $f.root 'FOCUS-EVIDENCE-GRANT.json') $g;Json (Join-Path $f.root 'FOCUS-EVIDENCE-CONSUMED.json') $page;Json (Join-Path $f.root 'FOCUS-EVIDENCE-PAGE.json') $page
   $event=[Threading.EventWaitHandle]::new($false,[Threading.EventResetMode]::ManualReset,('Local\PinfeatherFocusMonitor-'+$f.closed.nonce))
   if($mode -eq 'capture_failed'){$f.report.result.outcome='capture_failed'}
   if($mode -eq 'unknown'){$f.report.result.focus_evidence.result='unknown';$f.report.result.focus_evidence.quality='unknown'}
   # Keep FILETIMEs in nested JSON strings; JavaScript never parses or rounds them.
   $payload=@{root=$f.root;closed=($f.closed|ConvertTo-Json -Depth 12 -Compress);result=$(if($mode -eq 'missing'){$null}else{$f.report|ConvertTo-Json -Depth 12 -Compress})}
   $primary.StandardInput.WriteLine(($payload|ConvertTo-Json -Depth 12 -Compress));$primary.StandardInput.Flush()
   $inventoryFailure=($mode -eq 'inventory_failed')
   $inventory={if($inventoryFailure){@{status='query_failed';count=$null;error_type='synthetic'}}else{@{status='confirmed_count';count=0;error_type=''}}}.GetNewClosure()
   Assert ((& $inventory).status -ceq $(if($inventoryFailure){'query_failed'}else{'confirmed_count'})) 'inventory fixture lost its captured case'
   $monitorStarted=$true;$r=Invoke-FocusEvidenceMonitor -Primary $primary -Root $f.root -Expected $f.expected -FinalInventory $inventory
   Assert ($r.primary_exited -and $r.primary_exit_code -eq 0 -and $r.held_primary_handle_until_exit -and $handle.IsClosed) 'synthetic primary lifecycle lost'
   Assert ($r.observation_assessment.observation_checks_passed -eq ($mode -in @('observed_no_send'))) 'monitor did not apply terminal observation verdict'
   Assert (!$r.observation_assessment.p1_accepted -and !$r.observation_assessment.authorizes_paste) 'monitor promoted native observation into P1/paste authority'
   if($mode -ne 'inventory_failed'){Assert (!$r.monitor_failed -and $r.closed_receipt_matches) 'nonpassing observation incorrectly failed process cleanup'}
   Json (Join-Path $f.root 'MONITOR-RESULT.json') $r
  } finally {
   if($primary -and !$monitorStarted){$primary.StandardInput.Dispose();if(!$primary.WaitForExit(11000)){$primary.Kill();$primary.WaitForExit()};$primary.Dispose()}
   if($event){$event.Dispose()}
  }
 }
}
if($RustFixture){
 Check 'actual_Rust_serialized_terminal_report_is_consumed_without_field_reconstruction' {
  $pointer=Get-Content -LiteralPath $RustFixture -Raw|ConvertFrom-Json -AsHashtable
  Assert ($pointer.synthetic_only -is [bool] -and $pointer.synthetic_only) 'Rust fixture not marked synthetic'
  $b=Get-Content -LiteralPath (Join-Path $pointer.root 'BINDING.json') -Raw|ConvertFrom-Json -AsHashtable
  $r=Get-FocusEvidenceAssessment -Root $pointer.root -Expected $b.expected -Grant $b.grant -ClosedReceipt $b.closed -ProcessChecksPassed $true
  Assert ($r.observation_checks_passed -and !$r.authorizes_paste -and !$r.p1_accepted) 'actual Rust producer did not match maintained PowerShell consumer'
 }
}
Json (Join-Path $TestRoot 'RESULTS.json') @{passed=$true;count=$cases.Count;cases=@($cases);native_executed=$false;rust_fixture_checked=[bool]$RustFixture}
Write-Output ('PASSED '+$cases.Count)
