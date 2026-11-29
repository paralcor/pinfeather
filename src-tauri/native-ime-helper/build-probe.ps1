param([Parameter(Mandatory=$true)][string]$OutputDirectory,[Parameter(Mandatory=$true)][string]$HelperManifest,[Parameter(Mandatory=$true)][ValidatePattern('^[a-f0-9]{64}$')][string]$MetadataSourceSha256,[ValidateSet('snapshot','revoke-on-compose')][string]$CapabilityProfile='snapshot',[string]$HelperGateTestBaseline,[ValidatePattern('^[a-f0-9]{64}$')][string]$HelperGateApprovedSha256)
$ErrorActionPreference='Stop'
$c1Source=[IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$c1Repo=[IO.Path]::GetDirectoryName($c1Source)
function Assert-C1Physical([string]$Full){
    $c1Current=[IO.Path]::GetPathRoot($Full)
    foreach($c1Part in $Full.Substring($c1Current.Length).Split('\')){
        $c1Current=Join-Path $c1Current $c1Part
        if((Test-Path -LiteralPath $c1Current) -and ((Get-Item -LiteralPath $c1Current -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)){throw 'Reparse paths are not accepted.'}
    }
}
function Assert-C1Path([string]$Path){
    if($Path -notmatch '^[A-Za-z]:\\' -or $Path.Contains('"')){throw 'An explicit absolute drive path is required.'}
    $c1Full=[IO.Path]::GetFullPath($Path)
    if(-not $c1Full.StartsWith('D:\Develop\Misc Workspace\archive\',[StringComparison]::OrdinalIgnoreCase)){throw 'C1 artifacts must stay inside the archive boundary.'}
    Assert-C1Physical $c1Full
    return $c1Full
}
$c1Output=Assert-C1Path $OutputDirectory
if($c1Output -eq $c1Repo -or $c1Output.StartsWith($c1Repo+'\',[StringComparison]::OrdinalIgnoreCase)){throw 'Output must be outside the repository.'}
if(Test-Path -LiteralPath $c1Output){throw 'Use a fresh output directory.'}
$c1ManifestPath=Assert-C1Path $HelperManifest
if([IO.Path]::GetFileName($c1ManifestPath) -ne 'manifest.json'){throw 'Expected the approved helper manifest filename.'}
if(-not $c1ManifestPath.StartsWith('D:\Develop\Misc Workspace\archive\',[StringComparison]::OrdinalIgnoreCase)){throw 'Helper manifest must be an approved archive artifact.'}
$c1Manifest=Get-Content -LiteralPath $c1ManifestPath -Raw | ConvertFrom-Json
if($c1Manifest.schema -ne 1 -or $c1Manifest.loaded -ne $false -or $c1Manifest.profile -ne 'x64-offline-build-only' -or $c1Manifest.build_id -notmatch '^[a-f0-9]{32}$' -or $c1Manifest.dll_sha256 -notmatch '^[a-f0-9]{64}$'){throw 'Unsupported helper manifest.'}
$c1Dll=Assert-C1Path $c1Manifest.dll
if([IO.Path]::GetFileName($c1Dll) -ne 'pinfeather_ime_helper.dll'){throw 'Expected the approved helper DLL filename.'}
if([IO.Path]::GetDirectoryName($c1Dll) -ne [IO.Path]::GetDirectoryName($c1ManifestPath) -or (Get-FileHash -LiteralPath $c1Dll -Algorithm SHA256).Hash.ToLowerInvariant() -ne $c1Manifest.dll_sha256){throw 'Helper artifact hash/path mismatch.'}
$c1Allowed=@('src/platform/native_ime_tsf.h','src/platform/native_ime_tsf.cpp','src/platform/native_ime_runtime.h','src/platform/native_ime_runtime.cpp','src/platform/native_ime_entry.cpp','src/native_ime_wire.rs','src/native_ime_service.rs','src/native_ime_gate.rs','src/lib.rs','build.rs','native-ime-helper/build.ps1')
if($c1Manifest.inputs.Count -ne $c1Allowed.Count){throw 'Incomplete helper inputs.'}
$c1Seen=@{}
$c3GateProvenance=$null
foreach($c1Input in $c1Manifest.inputs){
    if($c1Input.path -notin $c1Allowed -or $c1Seen.ContainsKey($c1Input.path)){throw 'Unexpected or duplicate helper input.'}
    $c1Seen[$c1Input.path]=$true
    $c1InputPath=Join-Path $c1Source $c1Input.path;Assert-C1Physical $c1InputPath
    $c3CurrentHash=(Get-FileHash -LiteralPath $c1InputPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if($c3CurrentHash -ne $c1Input.sha256){
        if($c1Input.path -ne 'src/native_ime_gate.rs' -or -not $HelperGateTestBaseline -or -not $HelperGateApprovedSha256){throw 'Helper sources changed; explicit approved test-only gate baseline required.'}
        $c3BaselinePath=Assert-C1Path $HelperGateTestBaseline
        if([IO.Path]::GetFileName($c3BaselinePath) -ne 'native_ime_gate.rs' -or (Get-FileHash -LiteralPath $c3BaselinePath -Algorithm SHA256).Hash.ToLowerInvariant() -ne $c1Input.sha256 -or $c3CurrentHash -ne $HelperGateApprovedSha256){throw 'Helper gate baseline/current approval mismatch.'}
        $c3Utf8=[Text.UTF8Encoding]::new($false,$true)
        $c3Before=$c3Utf8.GetString([IO.File]::ReadAllBytes($c3BaselinePath));$c3After=$c3Utf8.GetString([IO.File]::ReadAllBytes($c1InputPath))
        $c3Prefixes=@()
        foreach($c3Text in @($c3Before,$c3After)){
            $c3Markers=@("#[cfg(test)]`nmod tests {","#[cfg(test)]`r`nmod tests {")
            $c3Found=@($c3Markers | Where-Object {$c3Text.Contains($_)})
            if($c3Found.Count -ne 1){throw 'Unique test module boundary required.'}
            $c3At=$c3Text.IndexOf($c3Found[0],[StringComparison]::Ordinal)
            if($c3At -le 0 -or $c3At -ne $c3Text.LastIndexOf($c3Found[0],[StringComparison]::Ordinal)){throw 'Unique test module boundary required.'}
            $c3Prefixes+=([Convert]::ToBase64String($c3Utf8.GetBytes($c3Text.Substring(0,$c3At))))
        }
        if($c3Prefixes[0] -cne $c3Prefixes[1]){throw 'Helper gate production prefix changed.'}
        $c3GateProvenance=@{path=$c1Input.path;baseline=$c3BaselinePath;baseline_sha256=$c1Input.sha256;approved_current_sha256=$HelperGateApprovedSha256;production_prefix_byte_identical=$true}
    }
}
[void][IO.Directory]::CreateDirectory($c1Output)
$c1Header=Join-Path $c1Output 'probe_expected_build.h'
function C1-Literal([string]$Value){return $Value.Replace('\','\\').Replace('"','\"')}
$c1ManifestHash=(Get-FileHash -LiteralPath $c1ManifestPath -Algorithm SHA256).Hash.ToLowerInvariant()
$c1Definitions=@('#pragma once',('#define PF_C3A_REVOCATION '+$(if($CapabilityProfile -eq 'revoke-on-compose'){'1'}else{'0'})),('#define PF_C1_DLL_PATH L"'+(C1-Literal $c1Dll)+'"'),('#define PF_C1_MANIFEST_PATH L"'+(C1-Literal $c1ManifestPath)+'"'),('#define PF_C1_PROBE_PATH L"'+(C1-Literal (Join-Path $c1Output 'capability_probe_ordinary.exe'))+'"'),('#define PF_C1_DLL_SHA "'+$c1Manifest.dll_sha256+'"'),('#define PF_C1_BUILD_ID "'+$c1Manifest.build_id+'"'),('#define PF_C1_MANIFEST_SHA "'+$c1ManifestHash+'"'))
[IO.File]::WriteAllLines($c1Header,$c1Definitions,[Text.UTF8Encoding]::new($false))
$c1Vswhere='C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe'
$c1Install=(& $c1Vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath).Trim()
if($LASTEXITCODE -ne 0 -or -not $c1Install){throw 'Installed MSVC not found.'}
$c1Vcvars=Join-Path $c1Install 'VC\Auxiliary\Build\vcvars64.bat'
$c1Start=[Diagnostics.ProcessStartInfo]::new();$c1Start.FileName=$env:ComSpec;$c1Start.Arguments='/d /s /c ""'+$c1Vcvars+'" >nul && set"'
$c1Start.UseShellExecute=$false;$c1Start.CreateNoWindow=$true;$c1Start.RedirectStandardOutput=$true;$c1Start.RedirectStandardError=$true
$c1Process=[Diagnostics.Process]::Start($c1Start);$c1Stdout=$c1Process.StandardOutput.ReadToEndAsync();$c1Stderr=$c1Process.StandardError.ReadToEndAsync();$c1Process.WaitForExit();$c1Exit=$c1Process.ExitCode
$c1Environment=$c1Stdout.Result -split '\r?\n';$c1EnvironmentError=$c1Stderr.Result;$c1Process.Dispose()
if($c1Exit -ne 0){throw ('MSVC environment failed: '+$c1EnvironmentError)}
foreach($c1Line in $c1Environment){if($c1Line -match '^([^=]+)=(.*)$'){[Environment]::SetEnvironmentVariable($matches[1],$matches[2],'Process')}}
$c1Cl=(Get-Command cl.exe -CommandType Application).Source;$c1Link=(Get-Command link.exe -CommandType Application).Source;$c1Dump=(Get-Command dumpbin.exe -CommandType Application).Source
$c1Flags=@('/nologo','/c','/EHsc','/std:c++17','/MT','/O2','/Gy','/utf-8','/DUNICODE','/D_UNICODE',('/FI"'+$c1Header+'"'))
$c1Inputs=@('native-ime-helper/capability_probe.cpp','native-ime-helper/capability_probe_tests.cpp','native-ime-helper/build-probe.ps1','native-ime-helper/capability-page.html','src/platform/native_ime_tsf.h','src/platform/native_ime_tsf.cpp','src/platform/native_ime_runtime.h','src/platform/native_ime_runtime.cpp','src/platform/native_ime_entry.cpp','src/platform/auto_paste_uia.cpp','native-ime-helper/capability_supervisor.cpp','native-ime-helper/capability_supervisor_tests.cpp','native-ime-helper/capability_target.h','native-ime-helper/capability_target.cpp','native-ime-helper/capability_target_tests.cpp')
$c1Snapshot=Join-Path $c1Output 'source';$c1InputRecords=@()
foreach($c1Relative in $c1Inputs){
    $c1Original=Join-Path $c1Source $c1Relative;Assert-C1Physical $c1Original
    $c1Destination=Join-Path $c1Snapshot $c1Relative;[void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($c1Destination))
    [IO.File]::WriteAllBytes($c1Destination,[IO.File]::ReadAllBytes($c1Original))
    $c1Digest=(Get-FileHash -LiteralPath $c1Destination -Algorithm SHA256).Hash.ToLowerInvariant()
    if($c1Relative -eq 'src/platform/auto_paste_uia.cpp' -and $c1Digest -ne $MetadataSourceSha256){throw 'Unapproved metadata source snapshot.'}
    $c1Bound=@($c1Manifest.inputs | Where-Object {$_.path -eq $c1Relative})
    if($c1Bound.Count -eq 1 -and $c1Digest -ne $c1Bound[0].sha256){throw 'Helper source changed during snapshot.'}
    $c1InputRecords+=@{path=$c1Relative;sha256=$c1Digest}
}
$c1Objects=@{}
foreach($c1Relative in @('native-ime-helper/capability_probe.cpp','native-ime-helper/capability_probe_tests.cpp','src/platform/native_ime_tsf.cpp','src/platform/native_ime_runtime.cpp','src/platform/native_ime_entry.cpp','src/platform/auto_paste_uia.cpp','native-ime-helper/capability_target.cpp','native-ime-helper/capability_target_tests.cpp')){
    $c1Name=[IO.Path]::GetFileNameWithoutExtension($c1Relative);$c1Object=Join-Path $c1Output ($c1Name+'.obj');$c1Objects[$c1Name]=$c1Object
    $c1Response=Join-Path $c1Output ($c1Name+'.rsp')
    [IO.File]::WriteAllLines($c1Response,($c1Flags+@(('"'+(Join-Path $c1Snapshot $c1Relative)+'"'),('/Fo"'+$c1Object+'"'))),[Text.Encoding]::Unicode)
    & $c1Cl ('@'+$c1Response) 2>&1 | Out-File -LiteralPath (Join-Path $c1Output ($c1Name+'.log')) -Encoding utf8
    if($LASTEXITCODE -ne 0){throw ('C1 compile failed: '+$c1Name)}
}
$c1Artifacts=@()
foreach($c1Profile in @('ordinary','tests')){
    $c1Exe=Join-Path $c1Output ('capability_probe_'+$c1Profile+'.exe')
    $c1Names=if($c1Profile -eq 'ordinary'){@('capability_probe','capability_target','auto_paste_uia','native_ime_tsf','native_ime_runtime','native_ime_entry')}else{@('capability_probe_tests','native_ime_tsf','native_ime_runtime','native_ime_entry')}
    $c1LinkArgs=@('/NOLOGO','/MACHINE:X64','/SUBSYSTEM:CONSOLE','/OPT:REF','/OPT:ICF','/DYNAMICBASE','/NXCOMPAT',('/OUT:"'+$c1Exe+'"'))
    $c1LinkArgs+=@($c1Names | ForEach-Object {'"'+$c1Objects[$_]+'"'});$c1LinkArgs+=@('kernel32.lib','user32.lib','advapi32.lib','ole32.lib','oleaut32.lib','oleacc.lib','uiautomationcore.lib','bcrypt.lib','version.lib')
    $c1Response=Join-Path $c1Output ($c1Profile+'-link.rsp');[IO.File]::WriteAllLines($c1Response,$c1LinkArgs,[Text.Encoding]::Unicode)
    & $c1Link ('@'+$c1Response) 2>&1 | Out-File -LiteralPath (Join-Path $c1Output ($c1Profile+'-link.log')) -Encoding utf8
    if($LASTEXITCODE -ne 0){throw ('C1 link failed: '+$c1Profile)}
    foreach($c1Option in @('HEADERS','IMPORTS','EXPORTS')){& $c1Dump ('/'+$c1Option) $c1Exe 2>&1 | Out-File -LiteralPath (Join-Path $c1Output ($c1Profile+'-'+$c1Option.ToLowerInvariant()+'.log')) -Encoding utf8;if($LASTEXITCODE -ne 0){throw 'C1 static inspection failed.'}}
    $c1Artifacts+=@{profile=$c1Profile;path=$c1Exe;sha256=(Get-FileHash -LiteralPath $c1Exe -Algorithm SHA256).Hash.ToLowerInvariant();executed=$false}
}
$s1Header=Join-Path $c1Output 'supervisor_expected_build.h'
$s1Probe=@($c1Artifacts | Where-Object {$_.profile -eq 'ordinary'})[0]
$s1Definitions=@('#pragma once',('#define PF_S1_PROBE_SHA "'+$s1Probe.sha256+'"'),('#define PF_S1_SUPERVISOR_PATH L"'+(C1-Literal (Join-Path $c1Output 'capability_supervisor_ordinary.exe'))+'"'))
[IO.File]::WriteAllLines($s1Header,$s1Definitions,[Text.UTF8Encoding]::new($false))
foreach($s1Profile in @('ordinary','tests')){
    $s1Name=if($s1Profile -eq 'ordinary'){'capability_supervisor'}else{'capability_supervisor_tests'}
    $s1Object=Join-Path $c1Output ($s1Name+'.obj');$s1Response=Join-Path $c1Output ($s1Name+'.rsp')
    [IO.File]::WriteAllLines($s1Response,($c1Flags+@(('/FI"'+$s1Header+'"'),('"'+(Join-Path $c1Snapshot ('native-ime-helper/'+$s1Name+'.cpp'))+'"'),('/Fo"'+$s1Object+'"'))),[Text.Encoding]::Unicode)
    & $c1Cl ('@'+$s1Response) 2>&1 | Out-File -LiteralPath (Join-Path $c1Output ($s1Name+'.log')) -Encoding utf8
    if($LASTEXITCODE -ne 0){throw ('S1 compile failed: '+$s1Profile)}
    $s1Exe=Join-Path $c1Output ('capability_supervisor_'+$s1Profile+'.exe')
    $s1Link=@('/NOLOGO','/MACHINE:X64','/SUBSYSTEM:CONSOLE','/OPT:REF','/OPT:ICF','/DYNAMICBASE','/NXCOMPAT',('/OUT:"'+$s1Exe+'"'),('"'+$s1Object+'"'),'kernel32.lib','bcrypt.lib')
    $s1Response=Join-Path $c1Output ('supervisor-'+$s1Profile+'-link.rsp');[IO.File]::WriteAllLines($s1Response,$s1Link,[Text.Encoding]::Unicode)
    & $c1Link ('@'+$s1Response) 2>&1 | Out-File -LiteralPath (Join-Path $c1Output ('supervisor-'+$s1Profile+'-link.log')) -Encoding utf8
    if($LASTEXITCODE -ne 0){throw ('S1 link failed: '+$s1Profile)}
    foreach($s1Option in @('HEADERS','IMPORTS','EXPORTS')){& $c1Dump ('/'+$s1Option) $s1Exe 2>&1 | Out-File -LiteralPath (Join-Path $c1Output ('supervisor-'+$s1Profile+'-'+$s1Option.ToLowerInvariant()+'.log')) -Encoding utf8;if($LASTEXITCODE -ne 0){throw 'S1 static inspection failed.'}}
    $c1Artifacts+=@{profile=('supervisor_'+$s1Profile);path=$s1Exe;sha256=(Get-FileHash -LiteralPath $s1Exe -Algorithm SHA256).Hash.ToLowerInvariant();executed=$false}
}
$targetExe=Join-Path $c1Output 'capability_target_tests.exe'
$targetLink=@('/NOLOGO','/MACHINE:X64','/SUBSYSTEM:CONSOLE','/OPT:REF','/OPT:ICF','/DYNAMICBASE','/NXCOMPAT',('/OUT:"'+$targetExe+'"'),('"'+$c1Objects['capability_target_tests']+'"'),'kernel32.lib')
$targetResponse=Join-Path $c1Output 'target-tests-link.rsp';[IO.File]::WriteAllLines($targetResponse,$targetLink,[Text.Encoding]::Unicode)
& $c1Link ('@'+$targetResponse) 2>&1 | Out-File -LiteralPath (Join-Path $c1Output 'target-tests-link.log') -Encoding utf8
if($LASTEXITCODE -ne 0){throw 'Target tests link failed.'}
foreach($targetOption in @('HEADERS','IMPORTS','EXPORTS')){& $c1Dump ('/'+$targetOption) $targetExe 2>&1 | Out-File -LiteralPath (Join-Path $c1Output ('target-tests-'+$targetOption.ToLowerInvariant()+'.log')) -Encoding utf8;if($LASTEXITCODE -ne 0){throw 'Target tests static inspection failed.'}}
$c1Artifacts+=@{profile='target_tests';path=$targetExe;sha256=(Get-FileHash -LiteralPath $targetExe -Algorithm SHA256).Hash.ToLowerInvariant();executed=$false}
@{schema=2;capability_profile=$CapabilityProfile;capability_result_schema=$(if($CapabilityProfile -eq 'revoke-on-compose'){4}else{3});helper_gate_test_provenance=$c3GateProvenance;inputs=$c1InputRecords;snapshot_root=$c1Snapshot;metadata_source_sha256=$MetadataSourceSha256;helper_manifest=$c1ManifestPath;helper_manifest_sha256=$c1ManifestHash;helper_dll_sha256=$c1Manifest.dll_sha256;helper_build_id=$c1Manifest.build_id;generated_header_sha256=(Get-FileHash -LiteralPath $c1Header -Algorithm SHA256).Hash.ToLowerInvariant();supervisor_generated_header_sha256=(Get-FileHash -LiteralPath $s1Header -Algorithm SHA256).Hash.ToLowerInvariant();compiler=$c1Cl;flags=$c1Flags;artifacts=$c1Artifacts;ordinary_probe_run=$false;ordinary_supervisor_run=$false;dll_loaded=$false} | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $c1Output 'manifest.json') -Encoding utf8
Write-Output ('Built five profiles without running any: '+$c1Output)
