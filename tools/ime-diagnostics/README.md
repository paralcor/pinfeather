# Raw Input 离线诊断源码

这里保存已独立审阅的原生诊断生产者、五文件严格消费者、父监督及假依赖回归，未接入片羽运行时。`PROVENANCE.json` 记录逐文件字节长度、SHA256 和接受验证报告摘要；源码与接受副本逐字一致。目录内关闭文本换行转换，防止 Git 改写 bundle 所绑定的字节。

五文件为 `begin.json`、`result.json`、`diagnostics.json`、`capability.json` 和 `registration-proof.json`。消费者校验版本、重复键、每文件 4KiB、跨文件语义、run/PID/出生时间及原始注册项；父监督将报告摘要绑定到产生 facts 的首次消费字节，资源账本统计实际持有或未知状态的流。

`work/BUNDLE.json` 只供合成假依赖验证，`native_execution_authorized=false`。默认 `--live`、`NativeParent` 和 `from_system` 拒绝真实运行；目录不含现场入口、审批、ready 或探针 EXE。原生源码不能直接当作获准现场工具，任何模式的真实探针执行都需另行明确授权。诊断记录完成不代表有效 idle、持续所有权、正常原生清理或 IME 安全；自动回贴保持禁用。

## 文件

- `work/native/`：原生生产者和四组假 API 测试。
- `work/protocol_v4/`、`work/proof_reader.py`：严格消费者；`reference_protocol_v4/` 保留四文件兼容性对照。
- `work/supervise.py`、`process_adapter.py`、`native_wiring.py`、`win32_queries.py`：同一父监督路径，测试明确注入假 DLL、假 launcher 和假 clock。
- `work/test_*.py`、`parent_invariants.py`：消费者、父监督、资源与失败终态回归。
- `build_fake.ps1`、`check_mutations.py`、`check_parent_mutations.py`：假测试构建及错误实现反证。
- `gen_bundle.py`：合成 bundle 内容摘要生成器，不生成执行许可。

归档协调脚本、历史 scope、真实现场文件、旧许可及生成日志不作为此源码目录的运行依赖。

## 离线检查

本分支以历史提交 c0366bc 为基线，供离线诊断对照，无需合入应用。请在 Windows 准备 Python 3.9.13、MSVC 14.44.35207 和 SDK 10.0.22621.0。请确认 python 指向该版本，编译器及 SDK 路径与 build_fake.ps1 一致。适配器固定 Python subprocess 实现摘要；版本不同会保守拒绝，不自动安装或修改系统。以下命令在仓库根目录执行，只在临时目录的独立副本中产生测试文件，编译并运行命名的假 API 测试；不构建或运行实际探针。

```powershell
$checkRoot = Join-Path $env:TEMP 'pinfeather-ime-offline-check'
New-Item -ItemType Directory -Path $checkRoot -Force | Out-Null
$checkRun = Join-Path $checkRoot ([Guid]::NewGuid().ToString('N'))
Copy-Item -LiteralPath '.\tools\ime-diagnostics' -Destination $checkRun -Recurse
New-Item -ItemType Directory -Path (Join-Path $checkRun 'build') | Out-Null
foreach ($name in 'test_registration_proof', 'test_capability', 'test_runtime', 'test_repair_port') {
    & pwsh -NoProfile -File (Join-Path $checkRun 'build_fake.ps1') -Source ($name + '.cpp') -Tag green
    if ($LASTEXITCODE -ne 0) { throw "fake build failed: $name" }
    & (Join-Path $checkRun ('build\' + $name + '.green.exe'))
    if ($LASTEXITCODE -ne 0) { throw "fake test failed: $name" }
}
Push-Location (Join-Path $checkRun 'work')
try {
    & python -B -m unittest -v test_proof_reader test_snapshot_compatibility test_parent_five test_adapter test_native_wiring test_win32_queries
    if ($LASTEXITCODE -ne 0) { throw 'offline regression failed' }
} finally { Pop-Location }
```

接受验证为 20 个消费者方法、98 个父监督方法、4 组假 API、7 个原生新旧对照、12 项错误实现反证，0 skip。上面的便携检查运行 118 个 Python 方法和 4 组假 API；原生冻结版本的 7 项差分结果属于已封存验证证据，不能把便携检查冒充那次差分重跑。

真实 Win32 flags 读回、物理输入/设备通知正负对照、正常 REMOVE/排空/窗口/类释放及 IME/回贴仍待各自现场验收。历史 5 次原生观察、0 有效 idle；请求 0x2100、读回 0x0100 和 7 条 arrival 不能互相替代为通过证据。
