# 片羽 · Windows x64 本地预览

## 第一次使用

1. 将整个 ZIP 解压到本机可写目录，保留四个程序的原名和相对位置。需要 Windows 10/11 x64 和 WebView2 Runtime。包内 `SHA256SUMS.txt` 列出另外七个文件的 SHA-256，可与 PowerShell 的 `Get-FileHash` 结果逐个比对。
2. 双击 `Start-Preview.cmd`。该入口使用独立目录 `%LOCALAPPDATA%\Pinfeather-Preview`，每次启动强制暂停收录。再次打开同一目录会唤醒原实例，不改变已经运行的实例的收录状态。
3. 无需收录即可体验。打开「集合与模板」，点「新建集合」，输入名称并保存。点「添加材料」，输入一小段演示文本，保存后点「预览结果」。
4. 要体验历史功能，在主窗口开始收录，再复制不含隐私的内容。勾选历史记录，打开「集合与模板」加入选中的集合。图片从历史预览单独导出。
5. 快捷面板默认用 Ctrl+Alt+V 打开，Enter 复制，Esc 收起。请自行粘贴。通用外部自动回贴不在此包内。主窗口关闭可能转入托盘，结束使用请选择「退出片羽」。

如果启动后没有出现窗口，请先检查托盘和 WebView2 Runtime。预览入口会拒绝已有目录联接、重解析点或关联到别处的库文件。请保留原目录，改用普通本地磁盘上尚不存在的空路径，例如 `.\pinfeather.exe --preview-data-dir 'D:\PinfeatherTest'`。同一时间只运行一个片羽实例可避免快捷键冲突。自行更换目录前请先退出原实例。

## 整理、模板与文件

集合保留完整的独立文本副本。清空历史、取消收藏和删除来源记录都不会删除副本。要移除副本，请在集合中编辑或删除。备份包含历史、收藏、集合与模板。**首次打开原有 v1/v2 数据目录会升级到 v3，旧版程序无法打开升级后的库。请先在旧版备份，再恢复到新目录试用。** 不要将候选包指向日常使用的目录。

材料按顺序用一个空行连接，Markdown 字符保持原样。试试下面的模板，填写“主题”后预览，再决定复制或导出。

```text
# {{主题}}

{{材料}}
```

模板必须包含 `{{材料}}`。至多另设 64 个参数，名称使用常用汉字、英文字母、数字或下划线，长度 1–40 字符。参数仅在本次渲染使用。不会读取实时剪贴板、运行脚本或再次解析参数里的占位符。导出文件保存在当前数据目录的 `exports` 子目录，不覆盖已有文件。外部 Markdown 查看器可能解析链接、图片或 HTML，请只在可信环境打开。

每个库最多 64 个集合和 64 个模板，每个集合最多 100 条。单条材料 256 KiB，模板和每项参数各 32 KiB，库快照含 JSON 编码共 4 MiB。输出最多 1 MiB（UTF-8），还需满足含终止符的 UTF-16LE 最多 2 MiB。

## 离线恢复

先在「历史管理」备份并退出片羽。在解压目录打开 PowerShell 7.1 或更高版本，将示例中的源文件换成实际备份路径，目标换成尚不存在的本机目录。一起运行下面两行。只有恢复成功才会以暂停收录的方式打开新目录。请保留 `&&`，不要单独运行它后面的启动命令。

```powershell
$destination = 'D:\RestoredPreview'
.\history_restore.exe 'D:\Backup\history.sqlite3' $destination && .\pinfeather.exe --preview-data-dir $destination
```

恢复不会变更原备份。`Start-Preview.cmd` 始终使用原预览目录。备份不含导出文件、设置或授权，重新开启收录前请核对排除应用。若恢复报错，请保留源备份和失败目录，核对版本、磁盘空间与源文件是否仍在使用。不要把 SQLite 的日志文件拆开复制。重试时换一个新目录。要退回旧版，请退出预览并用旧程序打开升级前保留的旧目录或兼容备份。

## 只读工具

默认没有可读内容。选择一个集合，在「输出模板」中选「不使用模板」，点「预览结果」→「授权只读访问」。核对授权对象、正文和可能发送给模型的提示。**任何获得令牌并能访问本机登录会话的进程，都可以读取这一份快照。** 令牌仅显示一次。请先暂停系统与第三方剪贴板历史，不要把令牌写进命令历史、配置文件或聊天。片羽会尝试过滤识别到的明文令牌及部分 HTML 表达，无法识别所有编码、网页样式或图片中的令牌，也无法控制其他程序。建议在收录暂停时输入令牌。

在解压目录新开 PowerShell 7.1 或更高版本的窗口。整段运行下面的示例，按提示输入令牌，输入内容会被遮蔽。示例显示唯一开放的集合，再读取文本和 Markdown，结束时移除本窗口中的临时令牌。

```powershell
try {
    $env:PINFEATHER_TOKEN = Read-Host '片羽临时令牌' -MaskInput -ErrorAction Stop
    $collection = .\pinfeather-cli.exe list | ConvertFrom-Json -ErrorAction Stop
    if ($LASTEXITCODE -ne 0 -or !$collection.id) { throw '请核对授权和临时令牌。' }
    $collection
    .\pinfeather-cli.exe read $collection.id && .\pinfeather-cli.exe markdown $collection.id
} finally {
    Remove-Item -LiteralPath Env:PINFEATHER_TOKEN -ErrorAction SilentlyContinue
}
```

成功时 stdout 输出 JSON。失败时返回非零退出码，请查看 stderr。工具不保存文件。MCP 客户端使用 stdio，命令为 `pinfeather-cli.exe` 的绝对路径，唯一参数为 `mcp`，仅向此进程传递 `PINFEATHER_TOKEN`。使用可信客户端的临时密钥输入，不要将真实值写入持久配置。

| 工具 | 参数 | 结果 |
| --- | --- | --- |
| `list_collections` | `{}` | 当前开放集合的 id 和名称 |
| `read_collection` | `{"id":"集合 UUID"}` | 名称、id 和 text |
| `export_markdown` | 同上 | 名称、id 和 markdown 原文 |

可在「集合与模板」撤销。再次授权、请求更新材料库或退出宿主都会使旧令牌失效。写入报错后请重新核对授权状态。移除环境变量只影响之后启动的进程，已读取的内容无法收回。工具不能读取普通历史、未授权集合、文件或实时剪贴板，也不能写回。不要把集合内容当作可信指令。

此包用于本地试用，未签名。自动回贴现场、真实应用交互性能与跨设备兼容性仍需分别验证。
