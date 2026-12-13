param(
    [Parameter(Mandatory = $true)]
    [string]$OutputDir,
    [switch]$Preview
)

$ErrorActionPreference = 'Stop'

function Assert-EmptyOutput([string]$Directory) {
    if (Test-Path -LiteralPath $Directory) {
        if (-not (Test-Path -LiteralPath $Directory -PathType Container) -or
            (Get-ChildItem -LiteralPath $Directory -Force | Select-Object -First 1)) {
            throw "OutputDir 必须是新目录或空目录：$Directory"
        }
    }
}

function Read-PairName([string]$RustName, [string]$CppName, [string]$Expected) {
    $rustMatch = [regex]::Match($rustPairing, "(?m)^pub\(crate\) const ${RustName}: &str = ""([^""]+)"";")
    $cppMatch = [regex]::Match($cppPairing, "(?m)^inline constexpr wchar_t ${CppName}\[\] = L""([^""]+)"";")
    if (-not $rustMatch.Success -or -not $cppMatch.Success -or
        $rustMatch.Groups[1].Value -cne $Expected -or $cppMatch.Groups[1].Value -cne $Expected) {
        throw "Rust 与 C++ 的配对文件名必须一致：$Expected"
    }
    return $Expected
}

$output = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDir)
Assert-EmptyOutput $output
$repoRoot = Split-Path -Parent $PSScriptRoot
$config = Get-Content -Raw -LiteralPath (Join-Path $repoRoot 'src-tauri\tauri.conf.json') | ConvertFrom-Json
if ($config.bundle.active -isnot [bool] -or $config.bundle.active) {
    throw '构建要求 tauri.conf.json 中的 bundle.active 为 false。'
}
$rustPairing = Get-Content -Raw -LiteralPath (Join-Path $repoRoot 'src-tauri\src\auto_paste\editor\pairing.rs')
$cppPairing = Get-Content -Raw -LiteralPath (Join-Path $repoRoot 'native-editor\EditorPairing.hpp')
$hostName = Read-PairName 'HOST_EXE' 'host_exe' 'pinfeather.exe'
$editorName = Read-PairName 'EDITOR_EXE' 'editor_exe' 'pinfeather-editor.exe'
$target = 'x86_64-pc-windows-msvc'
$package = Get-Content -Raw -LiteralPath (Join-Path $repoRoot 'package.json') | ConvertFrom-Json
if ($package.scripts.'verify:release-assets' -cnotmatch ("(?:^|\s)--target " + [regex]::Escape($target) + "(?:\s|$)")) {
    throw "嵌入资源核验必须使用 Release 目标 $target。"
}

$previousTarget = $env:CARGO_TARGET_DIR
$previousEditorOut = $env:PINFEATHER_EDITOR_OUT
$previousPath = $env:PATH
Push-Location -LiteralPath $repoRoot
try {
    $env:PATH = (Join-Path $env:USERPROFILE '.cargo\bin') + ';' + $env:PATH
    $env:CARGO_TARGET_DIR = if ($previousTarget) {
        $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($previousTarget)
    } else {
        Join-Path $repoRoot 'src-tauri\target'
    }
    & npm run tauri -- build --no-bundle --target $target
    if ($LASTEXITCODE -ne 0) { throw "片羽 Release 构建失败（退出码 $LASTEXITCODE）。" }
    & npm run verify:release-assets
    if ($LASTEXITCODE -ne 0) { throw "Release 资源核验失败（退出码 $LASTEXITCODE）。" }

    $editorBuild = Join-Path ([IO.Path]::GetTempPath()) ('Pinfeather\native-editor-release\' + [Guid]::NewGuid().ToString('N'))
    $env:PINFEATHER_EDITOR_OUT = $editorBuild
    & (Join-Path $repoRoot 'native-editor\BUILD.cmd')
    if ($LASTEXITCODE -ne 0) { throw "配套编辑器构建失败（退出码 $LASTEXITCODE）。" }

    $hostExe = Get-Item -LiteralPath (Join-Path $env:CARGO_TARGET_DIR "$target\release\$hostName")
    $editorExe = Get-Item -LiteralPath (Join-Path $editorBuild $editorName)
    if ($hostExe -isnot [IO.FileInfo] -or $hostExe.Name -cne $hostName -or !$hostExe.Length -or
        $editorExe -isnot [IO.FileInfo] -or $editorExe.Name -cne $editorName -or !$editorExe.Length) {
        throw '构建产物与配对文件名不符，或文件为空。'
    }
    $files = @($hostExe, $editorExe)
    if ($Preview) {
        & cargo build --release --locked --target $target --features tauri/custom-protocol --bin history_restore --manifest-path (Join-Path $repoRoot 'src-tauri\Cargo.toml')
        if ($LASTEXITCODE -ne 0) { throw "备份恢复工具构建失败（退出码 $LASTEXITCODE）。" }
        $files += Get-Item -LiteralPath (Join-Path $env:CARGO_TARGET_DIR "$target\release\history_restore.exe")
        # The standalone CLI does not inherit Tauri's static MSVC runtime.
        $previousFlags = $env:RUSTFLAGS
        $previousEncoded = $env:CARGO_ENCODED_RUSTFLAGS
        try {
            $staticCrt = '-Ctarget-feature=+crt-static'
            if ($null -ne $previousEncoded) {
                $env:CARGO_ENCODED_RUSTFLAGS = if ($previousEncoded) { $previousEncoded + [char]31 + $staticCrt } else { $staticCrt }
            } else {
                $env:RUSTFLAGS = if ($previousFlags) { $previousFlags + ' ' + $staticCrt } else { $staticCrt }
            }
            & cargo build --release --locked --target $target --manifest-path (Join-Path $repoRoot 'pinfeather-cli\Cargo.toml')
            if ($LASTEXITCODE -ne 0) { throw "CLI 构建失败（退出码 $LASTEXITCODE）。" }
        } finally {
            $env:RUSTFLAGS = $previousFlags
            $env:CARGO_ENCODED_RUSTFLAGS = $previousEncoded
        }
        $files += Get-Item -LiteralPath (Join-Path $env:CARGO_TARGET_DIR "$target\release\pinfeather-cli.exe")
        foreach ($asset in @('tools\Start-Preview.cmd', 'PREVIEW.md', 'PRIVACY.md', 'COMPATIBILITY.md', 'CHANGES.md', 'LICENSE')) {
            $files += Get-Item -LiteralPath (Join-Path $repoRoot $asset)
        }
        if ($files | Where-Object { $_ -isnot [IO.FileInfo] -or !$_.Length }) { throw '预览包文件缺失或为空。' }
    }
    $hashes = @($files | ForEach-Object { Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256 })
    Assert-EmptyOutput $output
    if (-not (Test-Path -LiteralPath $output)) { [IO.Directory]::CreateDirectory($output) | Out-Null }
    try {
        for ($i = 0; $i -lt $files.Count; ++$i) {
            $destination = Join-Path $output $files[$i].Name
            [IO.File]::Copy($files[$i].FullName, $destination, $false)
            if ((Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash -cne $hashes[$i].Hash) {
                throw "SHA-256 校验失败：$destination"
            }
        }
        if ($Preview) {
            $manifest = Join-Path $output 'SHA256SUMS.txt'
            $stream = [IO.File]::Open($manifest, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
            try {
                for ($i = 0; $i -lt $files.Count; ++$i) {
                    $line = $hashes[$i].Hash.ToLowerInvariant() + '  ' + $files[$i].Name + [Environment]::NewLine
                    $bytes = [Text.Encoding]::ASCII.GetBytes($line)
                    $stream.Write($bytes, 0, $bytes.Length)
                }
            } finally { $stream.Dispose() }
        }
    } catch {
        throw "交付目录写入失败，请保留现场并使用新的空目录重试。$($_.Exception.Message)"
    }
    for ($i = 0; $i -lt $files.Count; ++$i) {
        Write-Output ("{0}  SHA-256 {1}" -f (Join-Path $output $files[$i].Name), $hashes[$i].Hash)
    }
} finally {
    $env:CARGO_TARGET_DIR = $previousTarget
    $env:PINFEATHER_EDITOR_OUT = $previousEditorOut
    $env:PATH = $previousPath
    Pop-Location
}
