# 片羽开发启动：仅为本脚本的子进程补 .cargo/bin PATH，不修改永久环境、执行策略或审批设置。
# 用法（沿用现有执行策略调用）：
#   powershell -File tools\dev.ps1 [-DataDir <完整绝对路径>] [-WithNativeEditor]
# 默认每次在系统临时目录下创建独立数据目录；需要复用数据时显式传入 -DataDir。
# 若当前执行策略阻止运行本脚本，会看到脚本被禁止运行的报错；请记录具体报错交回处理，
# 不要使用 -ExecutionPolicy Bypass 或 Set-ExecutionPolicy 绕过。
param(
    [string]$DataDir = (Join-Path ([System.IO.Path]::GetTempPath()) ('Pinfeather\dev\' + [Guid]::NewGuid().ToString('N'))),
    [switch]$WithNativeEditor
)

$ErrorActionPreference = 'Stop'

# 1) 在规范化、建目录、启动 npm 之前，校验原始 DataDir 为完整绝对路径。
#    完整绝对路径 = 盘符+\（如 C:\data）或 UNC（\\server\share）。拒绝空值、相对路径、
#    驱动相对（C:foo）、根相对（\foo），以及宿主同样拒绝的设备命名空间（\\?\、\\.\）。
if ([string]::IsNullOrWhiteSpace($DataDir)) {
    Write-Host 'DataDir 不能为空。用法：powershell -File tools\dev.ps1 -DataDir <完整绝对路径>'
    exit 1
}
if ($DataDir -match '^[\\/]{2}[?.][\\/]') {
    Write-Host "DataDir 不能使用设备命名空间路径（\\?\、\\.\）：$DataDir"
    exit 1
}
if (-not ($DataDir -match '^[A-Za-z]:[\\/]' -or $DataDir -match '^\\\\')) {
    Write-Host "DataDir 不是完整绝对路径（拒绝空值、相对路径、C:foo、\foo）：$DataDir"
    exit 1
}

$repoRoot = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $repoRoot

$env:PATH = (Join-Path $env:USERPROFILE '.cargo\bin') + ';' + $env:PATH

$listener = Get-NetTCPConnection -LocalPort 1420 -State Listen -ErrorAction SilentlyContinue
if ($listener) {
    $listener | ForEach-Object {
        $p = Get-Process -Id $_.OwningProcess -ErrorAction SilentlyContinue
        Write-Host ("端口 1420 已被占用：PID {0} ({1})。请先自行处理，本脚本不会结束其他进程。" -f $_.OwningProcess, $(if ($p) { $p.ProcessName } else { '未知进程' }))
    }
    exit 1
}

# 2) 校验通过后才规范化、创建目录并启动 npm
$resolved = [System.IO.Path]::GetFullPath($DataDir)
New-Item -ItemType Directory -Force -Path $resolved | Out-Null
Write-Host "数据目录：$resolved"
Write-Host "启动参数：--data-dir $resolved --start-paused"

if ($WithNativeEditor) {
    $editorBuild = Join-Path ([IO.Path]::GetTempPath()) ('Pinfeather\native-editor-dev\' + [Guid]::NewGuid().ToString('N'))
    $editorExe = Join-Path $editorBuild 'pinfeather-editor.exe'
    $previousEditorOut = $env:PINFEATHER_EDITOR_OUT
    try {
        $env:PINFEATHER_EDITOR_OUT = $editorBuild
        & (Join-Path $repoRoot 'native-editor\BUILD.cmd')
        $editorBuildStatus = $LASTEXITCODE
    } finally {
        $env:PINFEATHER_EDITOR_OUT = $previousEditorOut
    }
    if ($editorBuildStatus -ne 0 -or -not (Test-Path -LiteralPath $editorExe -PathType Leaf)) {
        Write-Host '配套编辑器构建失败，开发宿主未启动。'
        exit 1
    }
    Write-Host "配套编辑器：$editorExe"
    & npm run tauri -- dev -- -- --data-dir $resolved --start-paused --enable-native-editor-v1 $editorExe
    exit $LASTEXITCODE
}

# tauri dev 参数语义：第一个 -- 之后是 runner(cargo) 参数，第二个 -- 之后才是应用参数
& npm run tauri -- dev -- -- --data-dir $resolved --start-paused
exit $LASTEXITCODE
