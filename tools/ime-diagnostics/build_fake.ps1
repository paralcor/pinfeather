param([string]$Source='test_registration_proof.cpp',[string]$Tag='current',[switch]$SyntaxOnly)
$ErrorActionPreference='Stop'
$msvc='C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Tools\MSVC\14.44.35207'
$sdk='C:\Program Files (x86)\Windows Kits\10'
$includeVersion=Join-Path $sdk 'Include\10.0.22621.0'
$compiler=Join-Path $msvc 'bin\Hostx64\x64\cl.exe'
$arguments=@('/nologo','/std:c++17','/EHsc','/W4','/MD','/I', (Join-Path $msvc 'include'))
foreach($part in @('um','shared','ucrt')){$arguments+=@('/I',(Join-Path $includeVersion $part))}
$arguments+=Join-Path $PSScriptRoot ('work\native\'+$Source)
if($SyntaxOnly){$arguments+='/Zs'}else{
    $stem=[IO.Path]::GetFileNameWithoutExtension($Source)+'.'+$Tag
    $objectPath=Join-Path $PSScriptRoot ('build\'+$stem+'.obj')
    $exePath=Join-Path $PSScriptRoot ('build\'+$stem+'.exe')
    $arguments+="/Fo$objectPath"
    $arguments+="/Fe$exePath"
    $arguments+='/link'
    foreach($library in @((Join-Path $msvc 'lib\x64'),(Join-Path $sdk 'Lib\10.0.22621.0\ucrt\x64'),(Join-Path $sdk 'Lib\10.0.22621.0\um\x64'))){$arguments+="/LIBPATH:$library"}
}
& $compiler @arguments
exit $LASTEXITCODE
