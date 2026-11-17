param([Parameter(Mandatory=$true)][string]$OutputDirectory)
$ErrorActionPreference='Stop'
if($OutputDirectory -notmatch '^[A-Za-z]:\\'){throw 'OutputDirectory must be an explicit absolute drive path.'}
$imeOutput=[IO.Path]::GetFullPath($OutputDirectory)
$imeSource=[IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
if($imeOutput.StartsWith($imeSource+[IO.Path]::DirectorySeparatorChar,[StringComparison]::OrdinalIgnoreCase)){throw 'Build artifacts must be outside the source tree.'}
if(Test-Path -LiteralPath $imeOutput){throw 'OutputDirectory already exists; use a fresh build directory.'}
$imeAncestor=[IO.DirectoryInfo]::new($imeOutput)
while($null -ne $imeAncestor){
    if(Test-Path -LiteralPath $imeAncestor.FullName){
        if((Get-Item -LiteralPath $imeAncestor.FullName -Force).Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'OutputDirectory traverses a reparse point.'}
    }
    $imeAncestor=$imeAncestor.Parent
}
[void][IO.Directory]::CreateDirectory($imeOutput)
$imeInputs=@('src/platform/native_ime_tsf.h','src/platform/native_ime_tsf.cpp','src/platform/native_ime_runtime.h','src/platform/native_ime_runtime.cpp','src/platform/native_ime_entry.cpp','src/native_ime_wire.rs','src/native_ime_service.rs','src/native_ime_gate.rs','src/lib.rs','build.rs','native-ime-helper/build.ps1')
$imeFlags=@('/nologo','/c','/EHsc','/std:c++17','/MT','/O2','/Gy','/DUNICODE','/D_UNICODE','/DPF_IME_DLL_BUILD')
$imeLinkFlags=@('/NOLOGO','/DLL','/MACHINE:X64','/OPT:REF','/OPT:ICF','/DYNAMICBASE','/NXCOMPAT')
$imeHash=[Security.Cryptography.SHA256]::Create()
$imeBytes=[IO.MemoryStream]::new()
$imeManifestInputs=@()
foreach($imeRelative in $imeInputs){
    $imePath=Join-Path $imeSource $imeRelative
    $imeData=[IO.File]::ReadAllBytes($imePath)
    $imeName=[Text.Encoding]::UTF8.GetBytes($imeRelative+"`0")
    $imeBytes.Write($imeName,0,$imeName.Length);$imeBytes.Write($imeData,0,$imeData.Length)
    $imeManifestInputs+=@{path=$imeRelative;sha256=(Get-FileHash -LiteralPath $imePath -Algorithm SHA256).Hash.ToLowerInvariant();bytes=$imeData.Length}
}
$imeOptions=[Text.Encoding]::UTF8.GetBytes((($imeFlags+$imeLinkFlags) -join ' '))
$imeBytes.Write($imeOptions,0,$imeOptions.Length)
$imeBuildHash=([BitConverter]::ToString($imeHash.ComputeHash($imeBytes.ToArray()))).Replace('-','').ToLowerInvariant()
$imeBuildId=$imeBuildHash.Substring(0,32);$imeHash.Dispose();$imeBytes.Dispose()
$imeVswhere='C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe'
$imeInstall=(& $imeVswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath).Trim()
if($LASTEXITCODE -ne 0 -or -not $imeInstall){throw 'Installed MSVC discovery failed.'}
$imeVcvars=Join-Path $imeInstall 'VC\Auxiliary\Build\vcvars64.bat'
# Capture only into this child process; never print or persist environment values.
$imeStart=[Diagnostics.ProcessStartInfo]::new()
$imeStart.FileName=$env:ComSpec
$imeStart.Arguments='/d /s /c ""'+$imeVcvars+'" >nul && set"'
$imeStart.UseShellExecute=$false;$imeStart.CreateNoWindow=$true
$imeStart.RedirectStandardOutput=$true;$imeStart.RedirectStandardError=$true
$imeProcess=[Diagnostics.Process]::Start($imeStart)
$imeStdout=$imeProcess.StandardOutput.ReadToEndAsync();$imeStderr=$imeProcess.StandardError.ReadToEndAsync()
$imeProcess.WaitForExit();$imeExit=$imeProcess.ExitCode
$imeCompilerEnvironment=$imeStdout.Result -split '\r?\n';$imeEnvironmentError=$imeStderr.Result;$imeProcess.Dispose()
if($imeExit -ne 0){throw ('MSVC environment initialization failed: '+$imeEnvironmentError)}
foreach($imeLine in $imeCompilerEnvironment){if($imeLine -match '^([^=]+)=(.*)$'){[Environment]::SetEnvironmentVariable($matches[1],$matches[2],'Process')}}
$imeCl=(Get-Command cl.exe -CommandType Application).Source
$imeLink=(Get-Command link.exe -CommandType Application).Source
$imeDump=(Get-Command dumpbin.exe -CommandType Application).Source
$imeObjects=@()
foreach($imeName in @('native_ime_tsf','native_ime_runtime','native_ime_entry')){
    $imeObject=Join-Path $imeOutput ($imeName+'.obj');$imeObjects+=$imeObject
    $imeResponse=Join-Path $imeOutput ($imeName+'.rsp')
    $imeArguments=$imeFlags+@(('/DPF_IME_BUILD_HEX=\"'+$imeBuildId+'\"'),('"'+(Join-Path $imeSource ('src/platform/'+$imeName+'.cpp'))+'"'),('/Fo"'+$imeObject+'"'))
    [IO.File]::WriteAllLines($imeResponse,$imeArguments,[Text.Encoding]::Unicode)
    & $imeCl ('@'+$imeResponse) 2>&1 | Out-File -LiteralPath (Join-Path $imeOutput ($imeName+'.log')) -Encoding utf8
    if($LASTEXITCODE -ne 0){throw "Native compile failed: $imeName"}
}
$imeDll=Join-Path $imeOutput 'pinfeather_ime_helper.dll'
$imeLinkArguments=$imeLinkFlags+@(('/OUT:"'+$imeDll+'"'),('/IMPLIB:"'+(Join-Path $imeOutput 'pinfeather_ime_helper.lib')+'"'))
$imeLinkArguments+=@($imeObjects | ForEach-Object {'"'+$_+'"'})
$imeLinkArguments+=@('kernel32.lib','user32.lib','advapi32.lib','ole32.lib','bcrypt.lib')
$imeLinkResponse=Join-Path $imeOutput 'link.rsp'
[IO.File]::WriteAllLines($imeLinkResponse,$imeLinkArguments,[Text.Encoding]::Unicode)
& $imeLink ('@'+$imeLinkResponse) 2>&1 | Out-File -LiteralPath (Join-Path $imeOutput 'link.log') -Encoding utf8
if($LASTEXITCODE -ne 0){throw 'Native DLL link failed.'}
foreach($imeOption in @('HEADERS','EXPORTS','IMPORTS')){
    & $imeDump ('/'+$imeOption) $imeDll 2>&1 | Out-File -LiteralPath (Join-Path $imeOutput ($imeOption.ToLowerInvariant()+'.log')) -Encoding utf8
    if($LASTEXITCODE -ne 0){throw "Static inspection failed: $imeOption"}
}
$imeManifest=@{schema=1;build_id=$imeBuildId;source_build_sha256=$imeBuildHash;inputs=$imeManifestInputs;flags=$imeFlags;link_flags=$imeLinkFlags;compiler=$imeCl;compiler_version=(Get-Item -LiteralPath $imeCl).VersionInfo.FileVersion;dll=$imeDll;dll_sha256=(Get-FileHash -LiteralPath $imeDll -Algorithm SHA256).Hash.ToLowerInvariant();loaded=$false;profile='x64-offline-build-only'}
$imeManifest | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $imeOutput 'manifest.json') -Encoding utf8
Write-Output ('Built without loading: '+$imeDll)
