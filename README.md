<div align="center">

<img src="assets/icon/png/pinfeather-app-icon-512.png" alt="片羽" width="96">

# 片羽 Pinfeather

Windows 本地剪贴板历史

[English](README.en.md)

<p align="center">
  <a href="https://github.com/paralcor">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="assets/brand/paralcor-horizontal-dark.png">
      <img alt="PARALCOR" src="assets/brand/paralcor-horizontal-light.png" width="120">
    </picture>
  </a>
  <br>
  <sub>片羽是帕拉珂 / PARALCOR 品牌下的产品。</sub>
</p>

</div>

## 名字

片羽，即一片羽毛——很轻，随手就能拾起，也能随风落向别处。

词源取自「吉光片羽」。传说中的神兽吉光，纵使只留下一片毛羽也成珍宝，常用来比喻零碎却珍贵的事物。你日常复制过的句子、链接与图片，大多也是这样的碎片。

「片羽」亦谐音「片语」。剪贴板所承载的，正是流转于指尖的只言片语。

英文名 **Pinfeather** 原指幼鸟初生、尚裹在羽鞘里的新羽；而在剪贴板里，`pin` 恰好也是把重要内容「固定留存」的动作。

## 试用公开预览候选

**用过旧版预览请先备份。** `Start-Preview.cmd` 会复用原预览目录。首次打开 v1 至 v5 库将升级至 v6，仅支持旧格式的程序无法再打开这个库。请先用旧版备份并退出，保留原目录，按[离线恢复步骤](PREVIEW.md#离线恢复)将备份恢复到新目录。

第一次试用时，将 Windows x64 便携包解压后，双击 `Start-Preview.cmd`。首次使用时主窗暂停收录，数据留在 `%LOCALAPPDATA%\Pinfeather-Preview`。可直接在「集合与模板」新建材料，调整顺序、编辑副本、填写参数，预览后复制或导出。纯文本可导出 Markdown，图文集合可导出内嵌 PNG 的离线 HTML。

只读 CLI 和 MCP 默认关闭。明确授权后，持有临时令牌的本机客户端可读取一个纯文本集合的名称与正文。操作与撤销见[预览指南](PREVIEW.md)，数据与验收范围见[预览设计](rumo_clipboard_handoff/docs/pinfeather_public_preview.md)。

清空历史不会移除集合里的副本。试用前请查看[隐私说明](PRIVACY.md)、[兼容性清单](COMPATIBILITY.md)和[版本变更](CHANGES.md)。第一次使用可跟着[图文笔记示例](PREVIEW.md#试做一份图文笔记)操作。

## 当前状态

- **收录与检索**。手动开始或暂停收录，保存文字、链接以及来源应用提供的受支持格式。默认按字面搜索，主窗可切换全部或任一关键词，叠加短语、类型、来源、日期、标签和收藏筛选。
- **管理历史**。自动清理和连续复制收藏都需要主动开启。可先预览保留天数、条数和容量上限会影响多少条记录。收藏始终受保护。自动清理开启后，暂停收录启动时也会执行。
- **整理和复用**。在列表与卡片间切换，调整主题、密度和面板布局。在集合看板中移动或复制材料。可手动试算清洗结果，或启用自动规则，在复用单条或合并纯文本时处理。历史保留原文，可用「复制原文」绕过规则。模板只有在点击「读取当前剪贴板并预览」时才尝试读取当前文字。
- **快捷面板**。默认按 `Ctrl+Alt+V` 打开面板。可在主窗口从 `Ctrl+Alt`、`Ctrl+Shift`、`Ctrl+Alt+Shift` 搭配 A–Z 选择一个组合。应用成功后立即生效，并保存到当前数据目录。组合被占用或保存失败时继续使用原有热键。按 ↓ 浏览，按 Esc 收起，按空格将文字加入合并。目标合格时，Enter、Shift+Enter 或 Ctrl+1 至 Ctrl+9 可回贴文字，未取得回贴资格时仅复制。可在「面板操作」中分别开启单击回贴和悬停预览。单击回贴不可用时只预览。Ctrl+D 切换收藏，Ctrl+Shift+S 加入本次运行指定的快捷集合。
- **配套编辑器**。将 `pinfeather.exe` 与 `pinfeather-editor.exe` 放在同一目录后启动片羽，可从主窗口打开配套编辑器。编辑器是关闭后不保存正文的单行便签，最多 512 个 UTF-16 码元，支持拖拽选区、横向滚动、`Ctrl+A` 和 `Ctrl+Z`。从编辑器唤出快捷面板时，符合条件的单行文字可直接回贴。请在目标应用核对实际结果。
- **图片**。支持 PNG 和常见 DIB、DIBV5 位图，位图转为 PNG 保存。可查看缩略图，用「复制图片」写入 PNG 和兼容位图。加入集合时可以逐条选择正文或 PNG。图文复制提供 HTML 和纯文本，图片使用静态预览帧。目标应用可能只接受文字。
- **局域网同步**。在两台 Windows 设备上手动指定私网地址、核对安全码并分别确认。之后合规的新文字、链接和 PNG 会自动同步，集合需主动发送。收件不覆盖系统剪贴板。暂停收录后仍可能收发，停止同步请另点「暂停同步」。
- **本地管理**。设置应用排除规则，删除选中的未收藏条目或清空未收藏历史。已保存的历史可备份并恢复到新数据目录。[历史管理与恢复](rumo_clipboard_handoff/docs/pinfeather_personal_history.md)
- **已知限制**。图片兼容性取决于来源格式和目标应用，特殊编码及超限图片可能跳过。此前单机版本已在 Windows 11 家庭中文版（build 26200 x64）单机完成手动跨应用矩阵（Edge / VS Code / Windows Terminal / 微软拼音 / 配套编辑器 / 管理员目标负例）、Store 1k–100k Release 搜索基准与真机 50 次热唤出测量。本版通用回贴和图文跨应用粘贴需单独验收，实体双机、交互冷启动、内存转场和真实界面搜索耗时仍待验证。

首次更改热键时，当前数据目录的 `settings.json` 会升级到版本 2，并保留应用排除规则。旧版片羽打开该文件时会保留文件并阻止收录，需用支持版本 2 的片羽读取设置。

## 启动与验证

在装有 Node.js、Rust MSVC 工具链、C++ 构建工具和 WebView2 的 Windows 环境中，从仓库根目录运行。收录默认在启动时暂停。可在主窗口为当前数据目录开启「启动时恢复上次手动收录状态」；`--start-paused` 可强制本次启动暂停。

```powershell
npm ci
.\tools\dev.ps1 -DataDir '<本次隔离数据目录的绝对路径>'
```

开发时加 `-WithNativeEditor` 会构建配套编辑器到独立临时目录，并把绝对路径传给宿主。普通桌面启动可用 `--enable-native-editor-v1 <编辑器绝对路径>` 覆盖同目录配对。编辑器也可双击启动，或用 `--serve --pinfeather-exe <片羽绝对路径>` 指定宿主。路径含不支持的重解析点时，将两个程序移至非同步、非联接的本地目录后重新启动。

```powershell
.\tools\build-release.ps1 -OutputDir '<新目录或空目录的绝对路径>'
```

Release 脚本校验嵌入资源，默认交付主程序和配套编辑器，并打印各自的 SHA-256。加上 `-Preview` 会一并构建 `pinfeather-cli.exe` 和 `history_restore.exe`，附上独立启动脚本、指南、许可证和 `SHA256SUMS.txt`。

前端检查运行 `npm test -- src tools --testTimeout 25000` 和 `npm run build`。编辑器桥接使用 Node 测试运行器，完整命令见[预览验证步骤](rumo_clipboard_handoff/docs/pinfeather_public_preview.md#可复核的离线检查)。桌面 Release 构建、Rust 测试及按改动范围选择的验收项见[贡献指南](CONTRIBUTING.md#构建与检查)。实际剪贴板、快捷面板和重启验收见[运行指南](rumo_clipboard_handoff/docs/pinfeather_development.md)。

## 参与

- [交接文档](rumo_clipboard_handoff/docs/pinfeather_project_handoff.md)：产品方向、版本路线和技术评审
- [界面原型](design/prototype/README.md)：用浏览器打开就能看的界面和交互，以及实现用的库
- [贡献指南](CONTRIBUTING.md)：提 issue 和 PR 的规则

欢迎用 [issue](https://github.com/paralcor/pinfeather/issues/new/choose) 提建议。安全问题请按 [SECURITY.md](SECURITY.md) 私下报告。

