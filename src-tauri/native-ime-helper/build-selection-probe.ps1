param([Parameter(Mandatory=$true)][string]$OutputDirectory,[ValidateSet('CoreOnly','SupervisedReader')][string]$BuildMode='CoreOnly')
$ErrorActionPreference='Stop'
if($OutputDirectory -notmatch '^[A-Za-z]:\\' -or $OutputDirectory -match '[\x00-\x1F"]' -or $OutputDirectory.Substring(3).Contains(':')){throw 'An absolute drive path without control characters or streams is required.'}
$s2Output=[IO.Path]::GetFullPath($OutputDirectory)
if(-not $s2Output.StartsWith('D:\Develop\Misc Workspace\archive\',[StringComparison]::OrdinalIgnoreCase)){throw 'Output must be inside the archive boundary.'}
function Assert-S2Physical([string]$Full){
    $s2Current=[IO.Path]::GetPathRoot($Full)
    foreach($s2Part in $Full.Substring($s2Current.Length).Split('\')){
        if(-not $s2Part){continue};$s2Current=Join-Path $s2Current $s2Part
        try{$s2Item=Get-Item -LiteralPath $s2Current -Force -ErrorAction Stop}catch{if($_.FullyQualifiedErrorId -like 'PathNotFound*'){continue};throw}
        if($s2Item.Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'Reparse paths are not accepted.'}
    }
}
Assert-S2Physical $s2Output
if(Test-Path -LiteralPath $s2Output){throw 'Use a fresh output directory.'}
$s2Inputs=@('selection_probe.cpp','selection_probe_tests.cpp','build-selection-probe.ps1','selection-page.html','capability_target.h')
$s2SourceRoot=$PSScriptRoot
if($BuildMode -eq 'SupervisedReader'){
    if(-not $s2Output.StartsWith('D:\Develop\Misc Workspace\archive\pinfeather-native-ime-selection-supervision\',[StringComparison]::OrdinalIgnoreCase)){throw 'SupervisedReader output must be inside the selection supervision task.'}
    $s2SourceRoot=Split-Path $PSScriptRoot -Parent
    $s2Inputs=@($s2Inputs | ForEach-Object {'native-ime-helper/'+$_})+@('native-ime-helper/selection_entry.cpp','native-ime-helper/selection_entry_tests.cpp','native-ime-helper/selection_supervisor_tests.cpp','native-ime-helper/capability_supervisor.cpp','native-ime-helper/capability_supervisor_tests.cpp','native-ime-helper/capability_probe.cpp','native-ime-helper/capability_target.cpp','src/platform/auto_paste_uia.cpp','src/platform/native_ime_runtime.h','src/platform/native_ime_tsf.h')
}
$s2Records=@()
foreach($s2Name in $s2Inputs){$s2Path=Join-Path $s2SourceRoot $s2Name;Assert-S2Physical $s2Path;$s2Records+=@{path=$s2Name;sha256=(Get-FileHash -LiteralPath $s2Path -Algorithm SHA256).Hash.ToLowerInvariant()}}
[void][IO.Directory]::CreateDirectory($s2Output)
$s2Snapshot=Join-Path $s2Output 'source';[void][IO.Directory]::CreateDirectory($s2Snapshot)
foreach($s2Input in $s2Records){
    $s2Dest=Join-Path $s2Snapshot $s2Input.path;[void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($s2Dest));[IO.File]::WriteAllBytes($s2Dest,[IO.File]::ReadAllBytes((Join-Path $s2SourceRoot $s2Input.path)))
    if((Get-FileHash -LiteralPath $s2Dest -Algorithm SHA256).Hash.ToLowerInvariant() -ne $s2Input.sha256){throw 'Input changed during snapshot.'}
}
$s2Helper=if($BuildMode -eq 'SupervisedReader'){Join-Path $s2Snapshot 'native-ime-helper'}else{$s2Snapshot}
$s2Vswhere='C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe'
$s2Install=(& $s2Vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath).Trim()
if($LASTEXITCODE -ne 0 -or -not $s2Install){throw 'Installed MSVC not found.'}
$s2Vcvars=Join-Path $s2Install 'VC\Auxiliary\Build\vcvars64.bat'
$s2Start=[Diagnostics.ProcessStartInfo]::new();$s2Start.FileName=$env:ComSpec;$s2Start.Arguments='/d /s /c ""'+$s2Vcvars+'" >nul && set"'
$s2Start.UseShellExecute=$false;$s2Start.CreateNoWindow=$true;$s2Start.RedirectStandardOutput=$true;$s2Start.RedirectStandardError=$true
$s2Process=[Diagnostics.Process]::Start($s2Start);$s2Stdout=$s2Process.StandardOutput.ReadToEndAsync();$s2Stderr=$s2Process.StandardError.ReadToEndAsync();$s2Process.WaitForExit();$s2Exit=$s2Process.ExitCode
$s2Environment=$s2Stdout.Result -split '\r?\n';$s2Error=$s2Stderr.Result;$s2Process.Dispose()
if($s2Exit -ne 0){throw ('MSVC environment failed: '+$s2Error)}
foreach($s2Line in $s2Environment){if($s2Line -match '^([^=]+)=(.*)$'){[Environment]::SetEnvironmentVariable($matches[1],$matches[2],'Process')}}
$s2Cl=(Get-Command cl.exe -CommandType Application).Source;$s2Link=(Get-Command link.exe -CommandType Application).Source;$s2Dump=(Get-Command dumpbin.exe -CommandType Application).Source
$s2Flags=@('/nologo','/c','/EHsc','/std:c++17','/MT','/O2','/Gy','/utf-8','/DUNICODE','/D_UNICODE')
$s2Invocations=@()
foreach($s2Name in @('selection_probe','selection_probe_tests')){
    $s2Rsp=Join-Path $s2Output ($s2Name+'.rsp');$s2Object=Join-Path $s2Output ($s2Name+'.obj')
    [IO.File]::WriteAllLines($s2Rsp,($s2Flags+@(('"'+(Join-Path $s2Helper ($s2Name+'.cpp'))+'"'),('/Fo"'+$s2Object+'"'))),[Text.Encoding]::Unicode)
    & $s2Cl ('@'+$s2Rsp) 2>&1 | Out-File -LiteralPath (Join-Path $s2Output ($s2Name+'-compile.log')) -Encoding utf8
    if($LASTEXITCODE -ne 0){throw ('Static compilation failed: '+$s2Name)}
    $s2Invocations+=@{kind='compile';name=$s2Name;response_file=[IO.Path]::GetFileName($s2Rsp);response_sha256=(Get-FileHash -LiteralPath $s2Rsp -Algorithm SHA256).Hash.ToLowerInvariant()}
    & $s2Dump /SYMBOLS $s2Object 2>&1 | Out-File -LiteralPath (Join-Path $s2Output ($s2Name+'-symbols.log')) -Encoding utf8
    if($LASTEXITCODE -ne 0){throw 'Object inspection failed.'}
}
$s2Exe=Join-Path $s2Output 'selection_probe_tests.exe';$s2Rsp=Join-Path $s2Output 'tests-link.rsp'
$s2LinkFlags=@('/NOLOGO','/MACHINE:X64','/SUBSYSTEM:CONSOLE','/OPT:REF','/OPT:ICF','/DYNAMICBASE','/NXCOMPAT','/HIGHENTROPYVA',('/OUT:"'+$s2Exe+'"'),('"'+(Join-Path $s2Output 'selection_probe_tests.obj')+'"'),'kernel32.lib')
[IO.File]::WriteAllLines($s2Rsp,$s2LinkFlags,[Text.Encoding]::Unicode)
& $s2Link ('@'+$s2Rsp) 2>&1 | Out-File -LiteralPath (Join-Path $s2Output 'tests-link.log') -Encoding utf8
if($LASTEXITCODE -ne 0){throw 'Fake tests link failed.'}
$s2Invocations+=@{kind='link';name='selection_probe_tests';arguments=$s2LinkFlags;response_file=[IO.Path]::GetFileName($s2Rsp);response_sha256=(Get-FileHash -LiteralPath $s2Rsp -Algorithm SHA256).Hash.ToLowerInvariant()}
foreach($s2Option in @('HEADERS','IMPORTS','EXPORTS')){
    & $s2Dump ('/'+$s2Option) $s2Exe 2>&1 | Out-File -LiteralPath (Join-Path $s2Output ('tests-'+$s2Option.ToLowerInvariant()+'.log')) -Encoding utf8
    if($LASTEXITCODE -ne 0){throw 'Fake artifact inspection failed.'}
}
$s2Tools=@($s2Cl,$s2Link,$s2Dump,$s2Vcvars) | ForEach-Object {@{path=$_;sha256=(Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash.ToLowerInvariant()}}
if($BuildMode -eq 'SupervisedReader'){
    function S2-Literal([string]$Text){return $Text.Replace('\','\\').Replace('"','\"')}
    $s2NativeRoot=Join-Path $s2Output 'field'
    $s2Reader=Join-Path $s2Output 'selection_reader.exe';$s2Supervisor=Join-Path $s2Output 'selection_supervisor.exe'
    $s2InputManifest=Join-Path $s2Output 'input-manifest.json'
    @{schema=2;profile='selection-supervised-reader-offline';inputs=$s2Records;tools=$s2Tools;flags=$s2Flags;task_root=$s2NativeRoot;reader=$s2Reader;supervisor=$s2Supervisor;duration_ms=45000;poll_ms=50;max_records=24;wall_ms=90000;kill_wait_ms=5000;product_permission=$false} | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $s2InputManifest -Encoding utf8
    $s2ManifestSha=(Get-FileHash -LiteralPath $s2InputManifest -Algorithm SHA256).Hash.ToLowerInvariant()
    $s2Header=Join-Path $s2Output 'selection-fixed.h'
    $s2Definitions=@('#pragma once','#define PF_SELECTION_SUPERVISION 1',('#define PF_SELECTION_ROOT L"'+(S2-Literal $s2NativeRoot)+'"'),('#define PF_SELECTION_PROBE_PATH L"'+(S2-Literal $s2Reader)+'"'),('#define PF_S1_SUPERVISOR_PATH L"'+(S2-Literal $s2Supervisor)+'"'),('#define PF_SELECTION_MANIFEST_PATH L"'+(S2-Literal $s2InputManifest)+'"'),('#define PF_SELECTION_MANIFEST_SHA "'+$s2ManifestSha+'"'))
    [IO.File]::WriteAllLines($s2Header,$s2Definitions,[Text.Encoding]::UTF8)
    $s2Artifacts=@()
    foreach($s2Artifact in @('selection_probe.obj','selection_probe_tests.obj','selection_probe_tests.exe')){$s2Artifacts+=@{path=$s2Artifact;sha256=(Get-FileHash -LiteralPath (Join-Path $s2Output $s2Artifact) -Algorithm SHA256).Hash.ToLowerInvariant()}}
    function Build-S2Object([string]$Name,[string]$Source,[string]$Header){
        $s2Object=Join-Path $s2Output ($Name+'.obj');$s2Rsp=Join-Path $s2Output ($Name+'.rsp');$s2Args=$s2Flags+@(('"'+$Source+'"'),('/Fo"'+$s2Object+'"'))
        if($Header){$s2Args+=('/FI"'+$Header+'"')};[IO.File]::WriteAllLines($s2Rsp,$s2Args,[Text.Encoding]::Unicode)
        & $s2Cl ('@'+$s2Rsp) 2>&1 | Out-File -LiteralPath (Join-Path $s2Output ($Name+'-compile.log')) -Encoding utf8
        if($LASTEXITCODE -ne 0){throw ('Selection object failed: '+$Name)}
        $script:s2Invocations+=@{kind='compile';name=$Name;arguments=$s2Args;response_file=[IO.Path]::GetFileName($s2Rsp);response_sha256=(Get-FileHash -LiteralPath $s2Rsp -Algorithm SHA256).Hash.ToLowerInvariant()}
        & $s2Dump /SYMBOLS $s2Object 2>&1 | Out-File -LiteralPath (Join-Path $s2Output ($Name+'-symbols.log')) -Encoding utf8
        if($LASTEXITCODE -ne 0){throw 'Selection symbol inspection failed.'}
        $script:s2Artifacts+=@{path=($Name+'.obj');sha256=(Get-FileHash -LiteralPath $s2Object -Algorithm SHA256).Hash.ToLowerInvariant()}
    }
    function Build-S2Executable([string]$Name,[string[]]$Objects,[string[]]$Libraries){
        $s2Binary=Join-Path $s2Output ($Name+'.exe');$s2Rsp=Join-Path $s2Output ($Name+'-link.rsp')
        $s2Args=@('/NOLOGO','/MACHINE:X64','/SUBSYSTEM:CONSOLE','/OPT:REF','/OPT:ICF','/DYNAMICBASE','/NXCOMPAT','/HIGHENTROPYVA',('/MAP:"'+(Join-Path $s2Output ($Name+'.map'))+'"'),('/OUT:"'+$s2Binary+'"'))
        $s2Args+=@($Objects | ForEach-Object {'"'+(Join-Path $s2Output ($_+'.obj'))+'"'});$s2Args+=$Libraries
        [IO.File]::WriteAllLines($s2Rsp,$s2Args,[Text.Encoding]::Unicode)
        & $s2Link ('@'+$s2Rsp) 2>&1 | Out-File -LiteralPath (Join-Path $s2Output ($Name+'-link.log')) -Encoding utf8
        if($LASTEXITCODE -ne 0){throw ('Selection link failed: '+$Name)}
        $script:s2Invocations+=@{kind='link';name=$Name;arguments=$s2Args;response_file=[IO.Path]::GetFileName($s2Rsp);response_sha256=(Get-FileHash -LiteralPath $s2Rsp -Algorithm SHA256).Hash.ToLowerInvariant()}
        foreach($s2Option in @('HEADERS','IMPORTS','EXPORTS')){
            & $s2Dump ('/'+$s2Option) $s2Binary 2>&1 | Out-File -LiteralPath (Join-Path $s2Output ($Name+'-'+$s2Option.ToLowerInvariant()+'.log')) -Encoding utf8
            if($LASTEXITCODE -ne 0){throw 'Selection artifact inspection failed.'}
        }
        $script:s2Artifacts+=@{path=($Name+'.exe');sha256=(Get-FileHash -LiteralPath $s2Binary -Algorithm SHA256).Hash.ToLowerInvariant()}
    }
    foreach($s2Name in @('selection_entry','selection_entry_tests')){Build-S2Object $s2Name (Join-Path $s2Helper ($s2Name+'.cpp')) $s2Header}
    Build-S2Object 'capability_target' (Join-Path $s2Helper 'capability_target.cpp') ''
    Build-S2Object 'auto_paste_uia' (Join-Path $s2Snapshot 'src/platform/auto_paste_uia.cpp') ''
    Build-S2Executable 'selection_reader' @('selection_entry','capability_target','auto_paste_uia') @('kernel32.lib','user32.lib','advapi32.lib','ole32.lib','oleaut32.lib','oleacc.lib','uiautomationcore.lib','bcrypt.lib')
    Build-S2Executable 'selection_entry_tests' @('selection_entry_tests') @('kernel32.lib')
    $s2SupervisorHeader=Join-Path $s2Output 'selection-supervisor-fixed.h'
    [IO.File]::WriteAllLines($s2SupervisorHeader,($s2Definitions+@('#define PF_S1_PROBE_SHA "'+(Get-FileHash -LiteralPath $s2Reader -Algorithm SHA256).Hash.ToLowerInvariant()+'"')),[Text.Encoding]::UTF8)
    Build-S2Object 'selection_supervisor' (Join-Path $s2Helper 'capability_supervisor.cpp') $s2SupervisorHeader
    Build-S2Object 'selection_supervisor_tests' (Join-Path $s2Helper 'selection_supervisor_tests.cpp') $s2SupervisorHeader
    Build-S2Executable 'selection_supervisor' @('selection_supervisor') @('kernel32.lib','bcrypt.lib')
    Build-S2Executable 'selection_supervisor_tests' @('selection_supervisor_tests') @('kernel32.lib')
    foreach($s2Legacy in @('c1','c3a')){
        $s2LegacyHeader=Join-Path $s2Output ($s2Legacy+'-fake-fixed.h')
        [IO.File]::WriteAllLines($s2LegacyHeader,@('#pragma once',('#define PF_C3A_REVOCATION '+$(if($s2Legacy -eq 'c3a'){'1'}else{'0'})),'#define PF_SELECTION_SUPERVISION 0',('#define PF_S1_PROBE_SHA "'+('4'*64)+'"'),('#define PF_C1_DLL_SHA "'+('1'*64)+'"'),('#define PF_C1_BUILD_ID "'+('3'*32)+'"'),('#define PF_C1_MANIFEST_SHA "'+('2'*64)+'"'),('#define PF_C1_DLL_PATH L"'+(S2-Literal (Join-Path $s2Output 'fake-only-unused/helper.dll'))+'"'),('#define PF_C1_MANIFEST_PATH L"'+(S2-Literal (Join-Path $s2Output 'fake-only-unused/manifest.json'))+'"'),('#define PF_C1_PROBE_PATH L"'+(S2-Literal (Join-Path $s2Output 'fake-only-unused/probe.exe'))+'"'),('#define PF_S1_SUPERVISOR_PATH L"'+(S2-Literal (Join-Path $s2Output 'fake-only-unused/supervisor.exe'))+'"')),[Text.Encoding]::UTF8)
        Build-S2Object ($s2Legacy+'_supervisor_tests') (Join-Path $s2Helper 'capability_supervisor_tests.cpp') $s2LegacyHeader
        Build-S2Executable ($s2Legacy+'_supervisor_tests') @($s2Legacy+'_supervisor_tests') @('kernel32.lib')
    }
    foreach($s2Generated in @('selection-fixed.h','selection-supervisor-fixed.h','c1-fake-fixed.h','c3a-fake-fixed.h','input-manifest.json')){$s2Artifacts+=@{path=$s2Generated;sha256=(Get-FileHash -LiteralPath (Join-Path $s2Output $s2Generated) -Algorithm SHA256).Hash.ToLowerInvariant()}}
    foreach($s2Input in $s2Records){if((Get-FileHash -LiteralPath (Join-Path $s2SourceRoot $s2Input.path) -Algorithm SHA256).Hash.ToLowerInvariant() -ne $s2Input.sha256){throw 'Source changed during build.'}}
    @{schema=2;profile='selection-supervised-reader-offline';inputs=$s2Records;tools=$s2Tools;flags=$s2Flags;invocations=$s2Invocations;artifacts=$s2Artifacts;input_manifest_sha256=$s2ManifestSha;ordinary_linked=$true;ordinary_run=$false;fixture_run=$false;page_opened=$false;helper_built=$false;product_permission=$false} | ConvertTo-Json -Depth 9 | Set-Content -LiteralPath (Join-Path $s2Output 'build-manifest.json') -Encoding utf8
    Write-Output ('Offline reader/supervisor linked; no executable run: '+$s2Output)
    return
}
@{schema=1;profile='selection-offline-core-only';inputs=$s2Records;compiler=$s2Cl;tools=$s2Tools;flags=$s2Flags;link_flags=$s2LinkFlags;native_object=(Join-Path $s2Output 'selection_probe.obj');native_object_sha256=(Get-FileHash -LiteralPath (Join-Path $s2Output 'selection_probe.obj') -Algorithm SHA256).Hash.ToLowerInvariant();fixture=$s2Exe;fixture_sha256=(Get-FileHash -LiteralPath $s2Exe -Algorithm SHA256).Hash.ToLowerInvariant();ordinary_linked=$false;ordinary_run=$false;fixture_run=$false;page_opened=$false;product_permission=$false;unlinked_dependency='cap_target::capture'} | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $s2Output 'manifest.json') -Encoding utf8
Write-Output ('Compiled adapter object and fake tests only: '+$s2Output)
