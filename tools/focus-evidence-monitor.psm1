#requires -Version 7.0
# Importing this module performs no process, filesystem or native operation.
Set-StrictMode -Version Latest

function Assert-FocusKeys($Value,[string[]]$Keys) {
    if ($Value -isnot [System.Collections.IDictionary] -or $Value.Count -ne $Keys.Count) { throw 'invalid_fields' }
    foreach ($key in $Keys) { if (@($Value.Keys) -cnotcontains $key) { throw 'invalid_fields' } }
}
function Assert-FocusJsonNode($Node) {
    if ($Node.ValueKind -eq [System.Text.Json.JsonValueKind]::Object) {
        $seen=[Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
        foreach ($property in $Node.EnumerateObject()) { if (!$seen.Add($property.Name)) { throw 'duplicate_field' }; Assert-FocusJsonNode $property.Value }
    } elseif ($Node.ValueKind -eq [System.Text.Json.JsonValueKind]::Array) {
        foreach ($item in $Node.EnumerateArray()) { Assert-FocusJsonNode $item }
    }
}
function Assert-FocusPath([string]$Path) {
    if (![IO.Path]::IsPathFullyQualified($Path)) { throw 'absolute_path_required' }
    $cursor=[IO.Path]::GetFullPath($Path)
    while ($cursor) {
        if ([IO.File]::Exists($cursor) -or [IO.Directory]::Exists($cursor)) {
            if (([IO.File]::GetAttributes($cursor) -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw 'reparse_refused' }
        }
        $cursor=[IO.Path]::GetDirectoryName($cursor)
    }
}
function Read-FocusJson([string]$Path) {
    Assert-FocusPath $Path
    $stream=[IO.File]::Open($Path,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete)
    try {
        if ($stream.Length -gt 8192) { throw 'document_oversized' }
        $bytes=[byte[]]::new(8193);$count=0
        while ($count -lt $bytes.Length) { $read=$stream.Read($bytes,$count,$bytes.Length-$count);if (!$read) { break };$count+=$read }
        if ($count -gt 8192) { throw 'document_oversized' }
        $text=[Text.UTF8Encoding]::new($false,$true).GetString($bytes,0,$count)
    } finally { $stream.Dispose() }
    $document=[System.Text.Json.JsonDocument]::Parse($text)
    try { Assert-FocusJsonNode $document.RootElement } finally { $document.Dispose() }
    ConvertFrom-Json -InputObject $text -AsHashtable -Depth 16 -ErrorAction Stop
}
function Write-FocusJsonNew([string]$Path,$Value,[ref]$Created) {
    Assert-FocusPath $Path
    $bytes=[Text.UTF8Encoding]::new($false).GetBytes(($Value|ConvertTo-Json -Depth 12 -Compress))
    if ($bytes.Length -gt 8192) { throw 'document_oversized' }
    $stream=[IO.File]::Open($Path,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::Read)
    if($Created){$Created.Value=$true}
    try { $stream.Write($bytes,0,$bytes.Length);$stream.Flush($true) } finally { $stream.Dispose() }
}
function Test-FocusInteger($Value) { ($Value -is [long] -or $Value -is [int] -or $Value -is [ulong]) -and $Value -ge 0 }
function Open-FocusProcess([uint32]$ProcessId,[uint64]$Created) {
    $process=[Diagnostics.Process]::GetProcessById($ProcessId)
    try {
        $null=$process.Handle
        if ($process.HasExited -or $process.StartTime.ToFileTimeUtc() -ne $Created) { throw 'process_instance_mismatch' }
        return $process
    } catch { $process.Dispose();throw }
}
function Test-FocusProcess($Process) { !$Process.HasExited }
function Open-FocusStop([string]$Nonce) {
    if ($Nonce -cnotmatch '^[a-f0-9]{32}$') { throw 'invalid_nonce' }
    [Threading.EventWaitHandle]::OpenExisting('Local\PinfeatherFocusMonitor-'+$Nonce)
}
function Assert-FocusGrant($Grant,$Expected,[string]$Root,[long]$NowMs) {
    Assert-FocusKeys $Expected @('owner_session','round_id','scope_sha256','candidate_sha256')
    Assert-FocusKeys $Grant @('schema','mode','global_cache_authorized','cache_fields','timing','monitor','session')
    Assert-FocusKeys $Grant.timing @('prepare_seconds','active_seconds')
    Assert-FocusKeys $Grant.monitor @('producer_pid','producer_created','max_age_ms')
    Assert-FocusKeys $Grant.session @('schema','mode','owner_session','round_id','scope_sha256','candidate_sha256','profile_dir','authorized','prepare_ready','authorization_source','issued_at','expires_at')
    $s=$Grant.session
    foreach($number in @($Grant.schema,$Grant.timing.prepare_seconds,$Grant.timing.active_seconds,$s.schema)){if(!(Test-FocusInteger $number)){throw 'grant_type_invalid'}}
    if($Grant.cache_fields -isnot [System.Collections.IList] -or $Grant.cache_fields.Count -ne 3){throw 'grant_type_invalid'}
    if ($Grant.schema -cne 4 -or $Grant.mode -cne 'focus_evidence_no_send' -or $Grant.global_cache_authorized -isnot [bool] -or !$Grant.global_cache_authorized -or ($Grant.cache_fields -join ',') -cne 'ProcessId,RuntimeId,ControlType' -or $Grant.timing.prepare_seconds -cne 1800 -or $Grant.timing.active_seconds -cne 270) { throw 'focus_grant_required' }
    foreach ($key in @('producer_pid','producer_created','max_age_ms')) { if (!(Test-FocusInteger $Grant.monitor[$key])) { throw 'monitor_binding_invalid' } }
    if ($Grant.monitor.producer_pid -le 0 -or $Grant.monitor.producer_pid -gt [int]::MaxValue -or $Grant.monitor.producer_created -le 0 -or $Grant.monitor.max_age_ms -ne 3000) { throw 'monitor_binding_invalid' }
    foreach ($key in @('owner_session','round_id')) { if ($Expected[$key] -isnot [string] -or $s[$key] -isnot [string] -or $Expected[$key] -cnotmatch '^[A-Za-z0-9-]{1,64}$' -or $s[$key] -cne $Expected[$key]) { throw 'grant_binding_mismatch' } }
    foreach ($key in @('scope_sha256','candidate_sha256')) { if ($Expected[$key] -isnot [string] -or $s[$key] -isnot [string] -or $Expected[$key] -cnotmatch '^[a-f0-9]{64}$' -or $s[$key] -cne $Expected[$key]) { throw 'grant_binding_mismatch' } }
    if ($s.schema -cne 1 -or $s.mode -cne 'no_send' -or $s.authorized -isnot [bool] -or !$s.authorized -or $s.prepare_ready -isnot [bool] -or $s.prepare_ready -or $s.authorization_source -isnot [string] -or [string]::IsNullOrWhiteSpace($s.authorization_source) -or $s.authorization_source.Length -gt 512 -or !(Test-FocusInteger $s.issued_at) -or !(Test-FocusInteger $s.expires_at) -or $s.issued_at -gt [math]::Floor($NowMs/1000) -or $s.expires_at -le [math]::Floor($NowMs/1000) -or $s.expires_at-$s.issued_at -gt 2070) { throw 'grant_expired_or_invalid' }
    if ($s.profile_dir -isnot [string] -or [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($s.profile_dir)) -cne $Root) { throw 'profile_scope_mismatch' }
}
function Assert-FocusReceipt($Receipt,$Grant,$Expected,[bool]$Closed=$false) {
    Assert-FocusKeys $Receipt @('schema','kind','generation','owner_session','round_id','scope_sha256','candidate_sha256','owned_resources_closed','authorizes_paste','retry_allowed','parent_pid','parent_created','nonce','producer_pid','producer_created')
    foreach($key in @('schema','parent_pid','parent_created','producer_pid','producer_created')){if(!(Test-FocusInteger $Receipt[$key])){throw 'receipt_type_invalid'}}
    foreach($key in @('kind','generation','owner_session','round_id','scope_sha256','candidate_sha256','nonce')){if($Receipt[$key] -isnot [string]){throw 'receipt_type_invalid'}}
    if ($Receipt.schema -cne 3 -or $Receipt.kind -cne 'focus_evidence_receipt' -or $Receipt.generation -isnot [string] -or $Receipt.generation -cnotmatch '^[a-f0-9]{32}$' -or $Receipt.nonce -isnot [string] -or $Receipt.nonce -cnotmatch '^[a-f0-9]{32}$' -or !(Test-FocusInteger $Receipt.parent_pid) -or $Receipt.parent_pid -le 0 -or $Receipt.parent_pid -gt [int]::MaxValue -or !(Test-FocusInteger $Receipt.parent_created) -or $Receipt.parent_created -le 0) { throw 'receipt_invalid' }
    foreach ($key in @('owner_session','round_id','scope_sha256','candidate_sha256')) { if ($Receipt[$key] -cne $Expected[$key]) { throw 'receipt_binding_mismatch' } }
    foreach ($key in @('producer_pid','producer_created')) { if ($Receipt[$key] -cne $Grant.monitor[$key]) { throw 'receipt_monitor_mismatch' } }
    if ($Receipt.parent_pid -eq $Receipt.producer_pid) { throw 'independent_monitor_required' }
    if ($Receipt.owned_resources_closed -isnot [bool] -or $Receipt.owned_resources_closed -ne $Closed) { throw 'receipt_closed_or_invalid' }
    foreach ($key in @('authorizes_paste','retry_allowed')) { if ($Receipt[$key] -isnot [bool] -or $Receipt[$key]) { throw 'receipt_closed_or_invalid' } }
}
function Assert-FocusSnapshot($Snapshot,$Receipt,$Grant,[long]$NowMs) {
    Assert-FocusKeys $Snapshot @('schema','kind','status','owner_session','round_id','scope_sha256','candidate_sha256','parent_pid','parent_created','generation','nonce','producer_pid','producer_created','sequence','updated_ms','expires_at','error_stage','error_category','error_type')
    foreach($key in @('schema','parent_pid','parent_created','producer_pid','producer_created','sequence','updated_ms','expires_at')){if(!(Test-FocusInteger $Snapshot[$key])){throw 'monitor_type_invalid'}}
    foreach($key in @('kind','status','owner_session','round_id','scope_sha256','candidate_sha256','generation','nonce','error_stage','error_category','error_type')){if($Snapshot[$key] -isnot [string]){throw 'monitor_type_invalid'}}
    if ($Snapshot.schema -cne 1 -or $Snapshot.kind -cne 'focus_evidence_monitor' -or $Snapshot.status -cne 'healthy' -or $Snapshot.error_stage -cne '' -or $Snapshot.error_category -cne '' -or $Snapshot.error_type -cne '') { throw 'monitor_not_healthy' }
    foreach ($key in @('owner_session','round_id','scope_sha256','candidate_sha256','parent_pid','parent_created','generation','nonce','producer_pid','producer_created')) { if ($Snapshot[$key] -cne $Receipt[$key]) { throw 'monitor_binding_mismatch' } }
    if (!(Test-FocusInteger $Snapshot.sequence) -or $Snapshot.sequence -le 0 -or !(Test-FocusInteger $Snapshot.updated_ms) -or $Snapshot.updated_ms -gt $NowMs -or $NowMs-$Snapshot.updated_ms -gt 3000 -or $Snapshot.expires_at -cne $Grant.session.expires_at) { throw 'monitor_stale_or_replayed' }
}
function New-FocusEvidenceReady {
    param([Parameter(Mandatory)][string]$Root,[Parameter(Mandatory)]$Expected,[Parameter(Mandatory)][string]$Source,
        [scriptblock]$OpenProcess={param($idValue,$created) Open-FocusProcess $idValue $created},[scriptblock]$OpenStop={param($nonce) Open-FocusStop $nonce},[scriptblock]$Clock={[DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()})
    $Root=[IO.Path]::GetFullPath($Root).TrimEnd('\');Assert-FocusPath $Root
    if ([string]::IsNullOrWhiteSpace($Source) -or $Source.Length -gt 512) { throw 'readiness_source_required' }
    $grantPath=Join-Path $Root 'FOCUS-EVIDENCE-GRANT.json';$grant=Read-FocusJson $grantPath
    Assert-FocusGrant $grant $Expected $Root (& $Clock)
    if ([IO.File]::Exists((Join-Path $Root 'FOCUS-EVIDENCE-CLOSED.json'))) { throw 'round_closed' }
    $consumed=Read-FocusJson (Join-Path $Root 'FOCUS-EVIDENCE-CONSUMED.json');$page=Read-FocusJson (Join-Path $Root 'FOCUS-EVIDENCE-PAGE.json')
    Assert-FocusReceipt $consumed $grant $Expected;Assert-FocusReceipt $page $grant $Expected
    foreach ($key in $page.Keys) { if ($page[$key] -cne $consumed[$key]) { throw 'page_consumed_mismatch' } }
    $parent=$null;$producer=$null;$stop=$null
    try {
        $parent=& $OpenProcess $page.parent_pid $page.parent_created;$producer=& $OpenProcess $grant.monitor.producer_pid $grant.monitor.producer_created;$stop=& $OpenStop $page.nonce
        if (!(Test-FocusProcess $parent) -or !(Test-FocusProcess $producer) -or $stop.WaitOne(0)) { throw 'monitor_stopped' }
        $snapshot=Read-FocusJson (Join-Path $Root 'FOCUS-EVIDENCE-MONITOR.json');Assert-FocusSnapshot $snapshot $page $grant (& $Clock)
        # A sequence is one atomic epoch update, never a mutable heartbeat under the same number.
        $second=Read-FocusJson (Join-Path $Root 'FOCUS-EVIDENCE-MONITOR.json');Assert-FocusSnapshot $second $page $grant (& $Clock)
        if ($second.sequence -lt $snapshot.sequence -or ($second.sequence -eq $snapshot.sequence -and ($second|ConvertTo-Json -Depth 8 -Compress) -cne ($snapshot|ConvertTo-Json -Depth 8 -Compress))) { throw 'monitor_replayed' }
        if (!(Test-FocusProcess $parent) -or !(Test-FocusProcess $producer) -or $stop.WaitOne(0)) { throw 'monitor_stopped' }
        $again=Read-FocusJson $grantPath
        if (($again|ConvertTo-Json -Depth 12 -Compress) -cne ($grant|ConvertTo-Json -Depth 12 -Compress) -or [IO.File]::Exists((Join-Path $Root 'FOCUS-EVIDENCE-CLOSED.json'))) { throw 'grant_changed_or_closed' }
        $ready=[ordered]@{schema=3;kind='focus_evidence_ready_permission';generation=$page.generation;owner_session=$Expected.owner_session;round_id=$Expected.round_id;scope_sha256=$Expected.scope_sha256;candidate_sha256=$Expected.candidate_sha256;ready=$true;source=$Source;parent_pid=$page.parent_pid;parent_created=$page.parent_created;nonce=$page.nonce;producer_pid=$page.producer_pid;producer_created=$page.producer_created;monitor_sequence=$second.sequence}
        Write-FocusJsonNew (Join-Path $Root 'FOCUS-EVIDENCE-READY.json') $ready
        return $ready
    } catch { if($stop){$null=$stop.Set()};throw }
    finally { if ($stop) {$stop.Dispose()};if ($producer) {$producer.Dispose()};if ($parent) {$parent.Dispose()} }
}
function New-FocusMonitorState($Binding) {
    Assert-FocusKeys $Binding @('owner_session','round_id','scope_sha256','candidate_sha256','parent_pid','parent_created','generation','nonce','producer_pid','producer_created','expires_at')
    $snapshot=[ordered]@{schema=1;kind='focus_evidence_monitor';status='starting'}
    foreach ($key in $Binding.Keys) { $snapshot[$key]=$Binding[$key] }
    $snapshot.sequence=0L;$snapshot.updated_ms=0L;$snapshot.error_stage='';$snapshot.error_category='';$snapshot.error_type=''
    [pscustomobject]@{Snapshot=$snapshot;FailureLatched=$false;Closed=$false;PublicationBlocked=$false}
}
function Publish-FocusMonitorState {
    param($State,[string]$Path,[ValidateSet('starting','healthy','failed','closed')][string]$Status,[string]$Stage='',[string]$Category='',[Type]$ExceptionType,[scriptblock]$StopSignal={},[long]$NowMs=([DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()))
    if ($State.PublicationBlocked) { & $StopSignal;throw 'monitor_publication_stopped' }
    if ($State.Closed) { throw 'monitor_epoch_closed' }
    if ($State.Snapshot.sequence -eq 0 -and [IO.File]::Exists($Path)) { $State.FailureLatched=$true;& $StopSignal;throw 'monitor_epoch_consumed' }
    if ($Status -eq 'failed' -and !$State.FailureLatched) {
        if ($Stage -cnotin @('bootstrap','primary_wait','receipt_read','state_publish','closed_receipt','final_inventory','deadline') -or $Category -cnotin @('query_failed','metadata_unknown','binding_mismatch','protocol_invalid','io_failed','deadline_elapsed','primary_exited')) { throw 'invalid_error_classification' }
        $State.FailureLatched=$true;$State.Snapshot.error_stage=$Stage;$State.Snapshot.error_category=$Category
        $State.Snapshot.error_type=if ($ExceptionType) { $name=$ExceptionType.FullName;if ($name -cmatch '^[A-Za-z0-9_.+`]{1,160}$') {$name}else{'System.Exception'} } else {''}
    }
    if ($State.FailureLatched) { $Status='failed'; & $StopSignal }
    elseif ($Status -eq 'closed') { & $StopSignal }
    elseif ($Status -eq 'starting' -and $State.Snapshot.status -ne 'starting') { throw 'monitor_state_regression' }
    $State.Snapshot.status=$Status;$State.Snapshot.sequence++;$State.Snapshot.updated_ms=$NowMs
    $temp=$Path+'.'+[Guid]::NewGuid().ToString('N')+'.tmp'
    $tempOwned=$false;$published=$false
    try {
        Assert-FocusPath $Path
        Write-FocusJsonNew $temp $State.Snapshot ([ref]$tempOwned)
        if ([IO.File]::Exists($Path)) { [IO.File]::Replace($temp,$Path,[NullString]::Value) } else { [IO.File]::Move($temp,$Path) }
        $published=$true
    } catch {
        if (!$State.FailureLatched) { $State.Snapshot.error_stage='state_publish';$State.Snapshot.error_category='io_failed';$State.Snapshot.error_type=$_.Exception.GetType().FullName }
        $State.FailureLatched=$true;$State.PublicationBlocked=$true;$State.Snapshot.status='failed';& $StopSignal;throw
    } finally {
        if($tempOwned -and !$published){
            # Only this CreateNew attempt owns this exact file. Never sweep older evidence.
            try {
                Assert-FocusPath $temp
                if([IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($temp)) -cne [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($Path))){throw 'monitor_temp_boundary_invalid'}
                [IO.File]::Delete($temp)
            } catch {
                $State.FailureLatched=$true;$State.PublicationBlocked=$true;$State.Snapshot.status='failed';& $StopSignal
                throw 'monitor_temp_cleanup_failed'
            }
        }
    }
    if ($Status -eq 'closed') { $State.Closed=$true }
    return $State.Snapshot
}
function Get-FocusFinalInventory {
    param([scriptblock]$Query,[scriptblock]$Classify)
    $ErrorActionPreference='Stop'
    try { $rows=@(& $Query) } catch { return @{status='query_failed';count=$null;error_type=$_.Exception.GetType().FullName} }
    $count=0
    foreach ($row in $rows) {
        try { $classification=& $Classify $row } catch { return @{status='metadata_unknown';count=$null;error_type=$_.Exception.GetType().FullName} }
        if ($classification -cnotin @('owned','unrelated','confirmed_exited')) { return @{status='metadata_unknown';count=$null;error_type=''} }
        if ($classification -eq 'owned') { $count++ }
    }
    return @{status='confirmed_count';count=$count;error_type=''}
}
function Get-FocusScopedProcessClass {
    param($Row,[string]$Candidate,[string]$Profile,[scriptblock]$ConfirmExited)
    # A missing CIM row alone is never proof of exit. Only a held instance handle can confirm it.
    if ($ConfirmExited -and (& $ConfirmExited $Row)) { return 'confirmed_exited' }
    if ($null -eq $Row -or [string]::IsNullOrWhiteSpace($Row.Name)) { return 'unknown' }
    if ($Row.Name -notin @('pinfeather.exe','msedgewebview2.exe')) { return 'unrelated' }
    if ($null -eq $Row.CreationDate -or $Row.CreationDate -isnot [DateTime] -or $null -eq $Row.ProcessId -or $Row.ProcessId -le 0) { return 'unknown' }
    if ($Row.Name -eq 'pinfeather.exe') {
        if ([string]::IsNullOrWhiteSpace($Row.ExecutablePath)) { return 'unknown' }
        if ($Row.ExecutablePath -ieq $Candidate) { return 'owned' };return 'unrelated'
    }
    if ($null -eq $Row.CommandLine -or $Row.CommandLine -isnot [string]) { return 'unknown' }
    if ($Row.CommandLine.Contains($Profile,[StringComparison]::OrdinalIgnoreCase)) { return 'owned' };return 'unrelated'
}
function Get-FocusEvidenceAssessment {
    param([string]$Root,$Expected,$Grant,$ClosedReceipt,$ProcessChecksPassed)
    $assessment=[ordered]@{status='unknown';reason='terminal_report_unavailable_or_invalid';observation_checks_passed=$false;p1_accepted=$false;authorizes_paste=$false;native_outcome=$null;focus_result=$null}
    if($ProcessChecksPassed -isnot [bool]){$assessment.reason='invalid_process_status';return [pscustomobject]$assessment}
    if(!$ProcessChecksPassed){$assessment.status='not_passed';$assessment.reason='process_checks_failed';return [pscustomobject]$assessment}
    try {
        Assert-FocusReceipt $ClosedReceipt $Grant $Expected $true
        foreach($name in @('PAGE','CONSUMED')){
            $receipt=Read-FocusJson (Join-Path $Root ('FOCUS-EVIDENCE-'+$name+'.json'));Assert-FocusReceipt $receipt $Grant $Expected
            foreach($key in @('parent_pid','parent_created','producer_pid','producer_created','generation','nonce')){if($receipt[$key] -cne $ClosedReceipt[$key]){throw 'result_receipt_mismatch'}}
        }
        $report=Read-FocusJson (Join-Path $Root 'FOCUS-EVIDENCE-RESULT.json')
        Assert-FocusKeys $report @('schema','kind','owner_session','round_id','scope_sha256','candidate_sha256','generation','nonce','parent_pid','parent_created','producer_pid','producer_created','result','authorizes_paste')
        if(!(Test-FocusInteger $report.schema) -or $report.schema -ne 1 -or $report.kind -isnot [string] -or $report.kind -cne 'focus_evidence_result' -or $report.authorizes_paste -isnot [bool] -or $report.authorizes_paste){throw 'result_invalid'}
        foreach($key in @('owner_session','round_id','scope_sha256','candidate_sha256','generation','nonce')){if($report[$key] -isnot [string] -or $report[$key] -cne $ClosedReceipt[$key]){throw 'result_binding_mismatch'}}
        foreach($key in @('parent_pid','parent_created','producer_pid','producer_created')){if(!(Test-FocusInteger $report[$key]) -or $report[$key] -cne $ClosedReceipt[$key]){throw 'result_binding_mismatch'}}
        $r=$report.result;Assert-FocusKeys $r @('phase','outcome','resources_closed','focus_evidence','cleanup')
        if($r.phase -isnot [string] -or @('closed','retained_blocked') -cnotcontains $r.phase -or $r.resources_closed -isnot [bool] -or $r.resources_closed -ne ($r.phase -ceq 'closed')){throw 'result_state_invalid'}
        if($null -ne $r.outcome -and ($r.outcome -isnot [string] -or @('observed_no_send','refused','cancelled','timeout','capture_failed','hotkey_failed','gui_failed','protocol_error','cleanup_failed') -cnotcontains $r.outcome)){throw 'result_outcome_invalid'}
        $e=$r.focus_evidence;Assert-FocusKeys $e @('result','initial_match','equal','different','unavailable','equal_after_different','product','other','unknown_pid','quality','coverage','pairing','authorizes_paste')
        foreach($key in @('initial_match','equal','different','unavailable','equal_after_different','product','other','unknown_pid','authorizes_paste')){if($e[$key] -isnot [bool]){throw 'result_evidence_type_invalid'}}
        foreach($key in @('result','quality','coverage','pairing')){if($e[$key] -isnot [string]){throw 'result_evidence_type_invalid'}}
        if(@('not_started','recorded','unknown','failed') -cnotcontains $e.result -or @('complete_local','unknown') -cnotcontains $e.quality -or $e.coverage -cne 'not_proven' -or $e.pairing -cne 'unpaired' -or $e.authorizes_paste -or ($e.equal_after_different -and !($e.equal -and $e.different))){throw 'result_evidence_invalid'}
        if($e.result -ceq 'recorded' -and (!$e.initial_match -or !($e.equal -or $e.different) -or $e.unavailable -or $e.quality -cne 'complete_local')){throw 'result_recorded_invalid'}
        $c=$r.cleanup;Assert-FocusKeys $c @('terminal','owned_resources_closed','subscription_cleanup')
        if($c.terminal -isnot [string] -or @('not_started','closed_confirmed','aborted_reaped','retained_blocked') -cnotcontains $c.terminal -or $c.owned_resources_closed -isnot [bool] -or $c.subscription_cleanup -isnot [string] -or @('not_started','confirmed','unconfirmed') -cnotcontains $c.subscription_cleanup){throw 'result_cleanup_invalid'}
        $assessment.native_outcome=$r.outcome;$assessment.focus_result=$e.result;$assessment.status='not_passed'
        if($r.outcome -cne 'observed_no_send'){$assessment.reason='native_outcome_not_observed'}
        elseif($r.phase -cne 'closed' -or !$r.resources_closed -or $c.terminal -cne 'closed_confirmed' -or !$c.owned_resources_closed -or $c.subscription_cleanup -cne 'confirmed'){$assessment.reason='cleanup_unconfirmed'}
        elseif($e.result -cne 'recorded'){$assessment.reason='focus_evidence_not_recorded'}
        else{$assessment.status='passed';$assessment.reason='';$assessment.observation_checks_passed=$true}
    } catch {}
    [pscustomobject]$assessment
}
function Invoke-FocusEvidenceMonitor {
    param([Parameter(Mandatory)]$Primary,[Parameter(Mandatory)][string]$Root,[Parameter(Mandatory)]$Expected,[scriptblock]$FinalInventory)
    # Caller launches only after its own native authorization. This owner never launches/restarts/terminates a product.
    $Root=[IO.Path]::GetFullPath($Root).TrimEnd('\');Assert-FocusPath $Root
    $null=$Primary.Handle;$created=0L;$stop=$null;$state=$null;$stage='bootstrap';$failed=$false
    $path=Join-Path $Root 'FOCUS-EVIDENCE-MONITOR.json'
    try {
    $created=$Primary.StartTime.ToFileTimeUtc()
    $grant=Read-FocusJson (Join-Path $Root 'FOCUS-EVIDENCE-GRANT.json');Assert-FocusGrant $grant $Expected $Root ([DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds())
    $own=[Diagnostics.Process]::GetCurrentProcess()
    try { if ($grant.monitor.producer_pid -ne $PID -or $grant.monitor.producer_created -ne $own.StartTime.ToFileTimeUtc()) { throw 'producer_instance_mismatch' } } finally { $own.Dispose() }
    if ([IO.File]::Exists($path)) {
        $prior=Read-FocusJson (Join-Path $Root 'FOCUS-EVIDENCE-CONSUMED.json');Assert-FocusReceipt $prior $grant $Expected
        if($prior.parent_pid -ne $Primary.Id -or $prior.parent_created -ne $created){throw 'primary_instance_mismatch'}
        $stop=Open-FocusStop $prior.nonce;$null=$stop.Set();throw 'monitor_epoch_consumed'
    }
    $initial=[ordered]@{};foreach($key in $Expected.Keys){$initial[$key]=$Expected[$key]};$initial.parent_pid=$Primary.Id;$initial.parent_created=$created;$initial.generation='';$initial.nonce='';$initial.producer_pid=$grant.monitor.producer_pid;$initial.producer_created=$grant.monitor.producer_created;$initial.expires_at=$grant.session.expires_at
    $state=New-FocusMonitorState $initial;$clock=[Diagnostics.Stopwatch]::StartNew()
        $null=Publish-FocusMonitorState $state $path starting
        while ($true) {
            $stage='primary_wait'
            try { if($Primary.HasExited){break} } catch {
                $failed=$true
                try{$null=Publish-FocusMonitorState $state $path failed -Stage primary_wait -Category query_failed -ExceptionType $_.Exception.GetType() -StopSignal {if($stop){$null=$stop.Set()}}}catch{if($stop){$null=$stop.Set()}}
                if($state.PublicationBlocked){break}
                Start-Sleep -Milliseconds 500
                continue
            }
            try {
                $stage='receipt_read'
                if (!$stop -and [IO.File]::Exists((Join-Path $Root 'FOCUS-EVIDENCE-CONSUMED.json'))) {
                    $consumed=Read-FocusJson (Join-Path $Root 'FOCUS-EVIDENCE-CONSUMED.json');Assert-FocusReceipt $consumed $grant $Expected
                    if ($consumed.parent_pid -ne $Primary.Id -or $consumed.parent_created -ne $created) { throw 'primary_instance_mismatch' }
                    $state.Snapshot.generation=$consumed.generation;$state.Snapshot.nonce=$consumed.nonce;$stop=Open-FocusStop $consumed.nonce
                }
                if ($stop -and $stop.WaitOne(0)) { throw 'monitor_stop_latched' }
                if ([DateTimeOffset]::UtcNow.ToUnixTimeSeconds() -ge $grant.session.expires_at -or ($state.Snapshot.status -eq 'starting' -and $clock.Elapsed.TotalSeconds -ge 30)) { $stage='deadline';throw 'monitor_deadline' }
                $status='starting'
                if ($stop -and [IO.File]::Exists((Join-Path $Root 'FOCUS-EVIDENCE-PAGE.json'))) {
                    $page=Read-FocusJson (Join-Path $Root 'FOCUS-EVIDENCE-PAGE.json');Assert-FocusReceipt $page $grant $Expected
                    foreach ($key in $page.Keys) { if ($page[$key] -cne $consumed[$key]) { throw 'page_consumed_mismatch' } }
                    $status='healthy'
                }
                $stage='state_publish';$null=Publish-FocusMonitorState $state $path $status -StopSignal {if($stop){$null=$stop.Set()}}
            } catch {
                $failed=$true;$category=if($stage -eq 'deadline'){'deadline_elapsed'}elseif($stage -eq 'state_publish'){'io_failed'}else{'protocol_invalid'}
                try { $null=Publish-FocusMonitorState $state $path failed -Stage $stage -Category $category -ExceptionType $_.Exception.GetType() -StopSignal {if($stop){$null=$stop.Set()}} } catch { if($stop){$null=$stop.Set()} }
                if($state.PublicationBlocked){break}
            }
            Start-Sleep -Milliseconds 500
        }
        $Primary.WaitForExit();if($stop){$null=$stop.Set()}
        $closedMatches=$false;$closed=$null
        try {
            $closed=Read-FocusJson (Join-Path $Root 'FOCUS-EVIDENCE-CLOSED.json');Assert-FocusReceipt $closed $grant $Expected $true
            foreach($key in @('parent_pid','parent_created','generation','nonce')){if($closed[$key] -cne $state.Snapshot[$key]){throw 'closed_binding_mismatch'}}
            $closedMatches=$true
        } catch {
            $failed=$true;$null=Publish-FocusMonitorState $state $path failed -Stage closed_receipt -Category protocol_invalid -ExceptionType $_.Exception.GetType() -StopSignal {if($stop){$null=$stop.Set()}}
        }
        if($Primary.ExitCode -ne 0){$failed=$true;$null=Publish-FocusMonitorState $state $path failed -Stage primary_wait -Category primary_exited -StopSignal {if($stop){$null=$stop.Set()}}}
        $stage='final_inventory'
        $inventory=if($FinalInventory){& $FinalInventory}else{@{status='not_sampled';count=$null;error_type=''}}
        if ($inventory.status -ne 'confirmed_count' -or $inventory.count -ne 0) { $failed=$true;$category=if($inventory.status -eq 'query_failed'){'query_failed'}else{'metadata_unknown'};$null=Publish-FocusMonitorState $state $path failed -Stage final_inventory -Category $category -StopSignal {if($stop){$null=$stop.Set()}} }
        $null=Publish-FocusMonitorState $state $path $(if($failed){'failed'}else{'closed'}) -StopSignal {if($stop){$null=$stop.Set()}}
        $processPassed=(!$failed -and !$state.FailureLatched -and $closedMatches -and $Primary.ExitCode -eq 0 -and $inventory.status -ceq 'confirmed_count' -and $inventory.count -ceq 0)
        $assessment=Get-FocusEvidenceAssessment -Root $Root -Expected $Expected -Grant $grant -ClosedReceipt $closed -ProcessChecksPassed $processPassed
        [pscustomobject]@{monitor_failed=$state.FailureLatched;primary_exited=$true;primary_exit_code=$Primary.ExitCode;closed_receipt_matches=$closedMatches;held_primary_handle_until_exit=$true;final_inventory=$inventory;descendants_not_sampled_during_interaction=$true;observation_assessment=$assessment}
    } catch {
        $failureType=$_.Exception.GetType()
        if(!$state){
            $binding=[ordered]@{};foreach($key in $Expected.Keys){$binding[$key]=$Expected[$key]};$binding.parent_pid=$Primary.Id;$binding.parent_created=$created;$binding.generation='';$binding.nonce='';$binding.producer_pid=$PID;$binding.producer_created=0L;$binding.expires_at=0L
            $state=New-FocusMonitorState $binding
        }
        # Publication may be unavailable. The held primary handle is retained even then.
        try{$null=Publish-FocusMonitorState $state $path failed -Stage $stage -Category metadata_unknown -ExceptionType $failureType -StopSignal {if($stop){$null=$stop.Set()}}}catch{if($stop){$null=$stop.Set()}}
        $Primary.WaitForExit()
        [pscustomobject]@{monitor_failed=$true;primary_exited=$true;primary_exit_code=$Primary.ExitCode;closed_receipt_matches=$false;held_primary_handle_until_exit=$true;final_inventory=@{status='not_confirmed';count=$null;error_type=''};descendants_not_sampled_during_interaction=$true;observation_assessment=(Get-FocusEvidenceAssessment -ProcessChecksPassed $false)}
    } finally { if($stop){$null=$stop.Set();$stop.Dispose()};$Primary.Dispose() }
}
Export-ModuleMember -Function New-FocusEvidenceReady,New-FocusMonitorState,Publish-FocusMonitorState,Get-FocusFinalInventory,Get-FocusScopedProcessClass,Invoke-FocusEvidenceMonitor,Get-FocusEvidenceAssessment
