# 片羽公开预览维护交接

2026-12-23 · [草稿 PR #13](https://github.com/paralcor/pinfeather/pull/13) · 主线 `b4d2614` → 预览代码 `c33e066`

**暂缓合并和发布。** 预览代码比主线多 69 个提交。同步发送时序存在已复现的隐私风险，请维护者先按[安全策略](../../SECURITY.md)核对私密报告，在隔离环境补回归测试。修复前请勿用真实剪贴板数据测试同步。合并、拆分或继续保留草稿由维护者决定。

## 从哪里接手

[原始目标](pinfeather_design_goals.md)和[首轮任务](pinfeather_first_iteration_tasks.md)优先打通 Windows 单机的收录、存储、检索、快捷面板和回贴。后续开发把集合、模板、只读工具与局域网同步提前放入同一候选。验收仍从单机开始。功能边界见[预览设计](pinfeather_public_preview.md)，操作步骤见[试用指南](../../PREVIEW.md)。

| 路径 | 当前行为 | 先读这些文件 |
| --- | --- | --- |
| 历史与复用 | 允许收录的内容保存在本地。可检索、收藏、管理保留规则。自动清洗在复用纯文本时生效，保留原文复制入口。 | [宿主](../../src-tauri/src/host.rs)、[存储](../../src-tauri/src/store.rs)、[主界面](../../src/App.tsx) |
| 快捷面板 | 列表 Enter 按目标资格尝试回贴或复制。单击回贴和悬停预览可分别启用。发送指令后仍需在目标应用确认插入。 | [面板](../../src-tauri/src/manual_panel.rs)、[回贴](../../src-tauri/src/auto_paste_host.rs) |
| 集合与工具 | 支持图文排序、模板、复制和离线导出。CLI/MCP 只可读取桌面主动授权的一份无模板纯文本快照。 | [材料](../../src-tauri/src/materials.rs)、[授权](../../src-tauri/src/sharing.rs)、[命令行](../../pinfeather-cli/src) |
| 同步 | 两台 Windows 设备手动配对，传送获准的新历史和手动确认的集合。暂停收录与暂停同步是两个独立操作。 | [存储请求](../../src-tauri/src/devices.rs)、[连接生命周期](../../src-tauri/src/lan.rs) |

## 建立可复查的基线

检出组织仓库的 `feature/preview-flow`。要重现下列结果，先在独立副本中检出 `c33e066`。按[贡献指南](../../CONTRIBUTING.md)准备 Windows x64 工具链、全新的测试数据目录和临时目录，运行其中的前端及 Rust 检查。另在仓库根目录执行以下命令。构建输出选择新的空目录。

```powershell
cargo test --locked --manifest-path pinfeather-cli/Cargo.toml
$output = Join-Path $env:PINFEATHER_TEST_DATA_ROOT 'preview-output'
pwsh -NoProfile -File .\tools\build-release.ps1 -OutputDir $output -Preview
```

12 月 23 日从隔离副本重建了预览包，嵌入资源检查 2 项通过。前端 802 项 Vitest 和 24 项 Node 测试通过。桌面 Rust 首轮出现管道超时，复测含文档测试共通过 1,124 项，跳过 8 项。独立 CLI 通过 17 项。复测未消除偶发时序风险。

12 月 13 日的 660 轮诊断含无网络宿主对照、固定配对库、持续增长和重复增长四组。仅启停宿主也出现进程私有内存上升。每轮停机后，各组 Rust 存活分配保持稳定，SQLite 计数归零。系统层增长原因仍未查明，不能据此排除泄漏。

**升级前保留旧库。** 主线使用 v2，候选将早期库升级到 v6。用旧版先备份并退出，保留原目录，用候选的 `history_restore.exe` 恢复至新目录。隔离样本的 4 项跨版本测试和 9 项命令行场景符合预期，包括升级提交前取消、重试和旧版拒绝 v6。退回时用旧版恢复升级前备份，只能回到备份时点。详见[离线恢复](../../PREVIEW.md#离线恢复)。

## 其余九项待修复问题

除第一项已用异常样本复现外，其余为代码审查发现，先用表中场景验证。Rust 路径相对 `src-tauri/src`。

| 场景 | 修复后应验证的结果 | 入口 |
| --- | --- | --- |
| 来源标记冲突的备份恢复成功，读取历史页失败 | 发布恢复结果前拒绝不一致数据，正常备份恢复后能列出历史 | `store/transfer_policy.rs`、`store/search.rs` |
| 启动时存储短暂失败，界面提示重试却没有同步线程 | 可恢复原配对或明确提示重启，不丢失队列 | `lan.rs`、`devices.rs` |
| 仅复制模式中首次清洗失败，换选另一条记录后按 Enter 仍被拒绝 | 新选择可独立复制，不重放失败请求 | `auto_paste.rs`、`auto_paste_host.rs` |
| 手动清洗复制期间刷新历史，写入结果消失 | 旧预览失效，已提交的结果仍可见 | `src/CleanText.tsx` |
| 保存保留规则时刷新，零删除成功后开关可能显示旧值 | 开关与限制符合实际保存的策略 | `src/HistoryTools.tsx` |
| 从面板追加集合后主窗仍显示旧授权或预览 | 主窗同步失效，保留编辑草稿 | `materials.rs`、`src/LibraryDialog.tsx` |
| 发送集合后立即预览，回执丢失，重试可能重复发送 | 发送成功、失败和超时均可辨识 | `src/LanSettings.tsx` |
| 导出写入期间退出，可能留下不完整文件 | 只有写入完成的文件才以最终文件名出现 | `export.rs`、`host.rs` |
| MCP 输出阻塞时，关闭输入到退出可能超过文档的六秒 | 在有排队请求和慢输出时从关闭输入起计时，核对退出码 | `pinfeather-cli/src/stdio.rs` |

## 合并前还需哪些证据

1. 在隔离数据上验证安全修复、异常恢复和保留规则。重跑自动化测试，记录失败和跳过项。
2. 按[验收计划](pinfeather_acceptance_plan.md)和[预览现场清单](pinfeather_public_preview.md)验证实体快捷键、中文输入法组词、焦点切换、通用回贴、跨应用图文和交互性能。记录实际插入次数。
3. 用两台独立 Windows 设备核对配对、暂停、断线恢复、撤销、重复收件及同步权限。已有回环测试无法证明真实双机行为。
