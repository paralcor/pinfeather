# 片羽公开预览开发基线

当前候选把自动清洗与快捷面板、两台 Windows 设备之间的局域网同步、图文集合交付放在同一条本地预览分支。用户已决定接入回贴分支，但没有完成真实桌面验收。原 MVP 的单机优先次序和 T4–T6 现场要求保留为验收基线。下表记录本轮取舍。

## 设计取舍

| 主题 | 本阶段约定 | 依据 |
| --- | --- | --- |
| 快捷面板 | 复用回贴分支的目标检查。列表 Enter 按资格回贴或复制，单击回贴和悬停预览分别选择开启 | 桌面目标必须有明确的可编辑和输入法空闲证据。单击无资格只预览，避免误写入 |
| 材料 | 保存文字、链接、代码和 PNG 的独立副本，主窗逐条明确选择格式。图文交付采用自包含 HTML 和纯文本 | 单文件可离线打开，避免图片目录失配。目标应用自行选择粘贴格式 |
| 存储 | v5 增加材料图片，v6 记录来源、发送许可、配对归属和队列。兼容 v1–v5 升级，恢复到新目录 | 备份只带已保存的库内容与来源限制，排除设备密钥、绑定和待发消息，恢复后关闭自动清理和连续复制收藏 |
| 渲染 | 纯文本按两个换行符连接，保留 Markdown 原文。动态值在用户主动预览时取一次，插入内容不再解析 | 不运行脚本。剪贴板变量必须主动读取。复制或导出消费同一次预览，动态结果不会开放给只读工具 |
| 授权 | 桌面端主动开放一个未应用模板的纯文本集合。临时令牌仅在本次进程有效，更新材料库、撤销或退出时失效 | 图文、未授权内容、设备配置和临时模板值不会通过工具接口开放 |
| 协作 | 独立控制台程序通过本机管道向宿主请求，CLI 和 MCP 只能列出、读取或返回授权快照的 Markdown | 进程启动和协议握手不足以证明读取权限 |
| 设备 | 同时绑定一个对端，手输私网地址，核对安全码后双向自动同步合规的新历史。手动确认发送集合 | 首版免自动发现。只有已配对的密钥能在改址或断线后恢复连接，收件不改写剪贴板 |

## 验收边界

单机验收沿用[验收计划](pinfeather_acceptance_plan.md)的分级证据。自动化验证使用合成数据、模拟写入器和一次性目录。真实桌面、跨设备、常驻内存及冷启动交互证据单列，不能用模拟结果替代。预览候选包只在本地交付。Windows x64 便携包的启动、备份、退回和临时授权见[预览指南](../../PREVIEW.md)。

## 实现与取舍

- **保存和交付**　`store/library.rs` 在同库保存带修订号的有序快照，更新须与当前修订号一致。用完整文字和独立 PNG 副本换取来源删除后仍可使用的能力，按记录和总字节限制增长。单条历史、合并及追加前核对正文、预览和 Unicode 格式。升级、恢复或启用自动清理时，启动前会逐条校验历史。关闭自动清理的现有 v6 库无需在普通启动时扫描全文。
- **只读范围**　宿主只向当前 Windows 登录会话开放本机命名管道，每次请求都需有效令牌。授权只覆盖一个已保存、未应用模板的集合快照，避免把临时参数和无关历史一并交给工具。客户端不打开数据库。本机编辑材料库时在写入请求入队前撤销授权。局域网新增集合时在成功提交后、通知界面前撤销授权，避免重复收件误撤销后来授予的访问权限。等待收件回执超时时也会撤销当时的授权。纯文本预览返回进程内的撤销计数 `share_generation`，授权请求须带回该值。即使材料库修订号未变，撤销前的预览也不能再用于授权。该计数只用于判断先后，不能用于读数据。撤销无法收回已经传出的字节。
- **MCP**　独立的 `pinfeather-cli` 使用 `rmcp 3.13.0`。测试覆盖 2024-11-05 与 2025-11-25 协商、参数错误、授权失效、背压和取消。每条输入至多 64 KiB，一个请求执行中时最多再排队八个请求。关闭输入后最多等待六秒排空，未完成时以非零状态退出。
- **预览入口**　`--preview-data-dir` 独占参数，强制新实例暂停，拒绝已有联接和指向其他文件的硬链接。开发环境使用 `--data-dir`。已配对目录的同步状态独立于启动收录开关，测量和专用编辑器观察模式不启动设备线程。使用试验目录时先检查本地路径，避免与日常库共用文件。

### 日用功能与原方案的取舍

- **历史管理**　自动清理默认关闭。暂停并等待队列清空后，先核对预览，再按一次性凭据应用。收藏受保护，集合保持独立。启用后的启动清理和入库淘汰由存储线程执行。删除事件使前端移除失效的选择和待合并项。标签保存在历史库中，支持条目编辑和全局改名。恢复流程详见[个人历史](pinfeather_personal_history.md)。
- **启动**　读取排除设置和启动偏好后，存储线程先与宿主确认，再以只读方式核对已有的非空库。进入读写阶段和提交旧库升级前都会核对退出状态。超过 3 秒仍在检查时，主窗可在暂停状态下等待，完成后须手动开启收录。未确认排除设置和启动偏好的超时仍然阻止收录。启动时若要淘汰记录，在同一写事务复核历史、按精确 ID 分批删除，提交前与退出互斥判定，退出先获准则回滚。
- **图片**　工作进程识别受支持的打包 DIB 和 DIBV5，解码校验后转成 PNG，沿用既有载荷、预览与导出接口。显式复制附带兼容位图。超限和不支持的编码不进入图片库。需要在真实来源和目标应用中另测透明度及格式选择。
- **搜索**　普通查询保留字面子串语义。主窗支持最多 16 个词的全部或任一匹配、短语、标签、来源、类型与本地日期。SQLite 连接注册只供直接 SQL 使用的确定性函数，按行至多做一次 ASCII 小写折叠，词项逐个绑定。短中文词和特殊符号沿用字面匹配，本轮不增加 FTS5 持久索引。宿主给排队和查询共用 5 秒时限，过期时存储线程跳过请求或由 SQLite 进度回调中断扫描。
- **视图**　主窗与快捷面板按页加载，用可见区域附近的行控制 DOM 规模。外观、密度和布局保存在 WebView 本地偏好中。集合看板复用带修订号的材料库，跨列移动与复制一次提交。标签仅属于历史。
- **连续复制**　默认关闭。用剪贴板变化序列、进程、窗口、格式和内容判断，间隔为 180–1500 毫秒，无需键盘监听。[Windows 枚举](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-enumclipboardformats)也包含[可转换格式](https://learn.microsoft.com/en-us/windows/win32/dataxchg/clipboard-formats)。有已保存的 Unicode 正文时允许附带 CF_TEXT、CF_OEMTEXT 和 [CF_LOCALE](https://learn.microsoft.com/en-us/windows/win32/dataxchg/standard-clipboard-formats)，有已保存的 PNG 时允许附带 CF_BITMAP 和 CF_PALETTE。两次遗漏集合须相同，其他遗漏和图片读取重试均跳过自动收藏。最近一次自动收藏可在主窗提示中撤销。自动收藏不改变显式复制或回贴。
- **自动清洗**　`automatic_cleaning.rs` 按目录保存版本化规则，默认关闭。按原文、来源进程名和原始类型匹配，命中的动作依次作用于复用文本，合并时逐条处理。HTML 提取优先读取已保存的片段，附带的 HTML 与纯文本必须在忽略 ASCII 布局空白后相符。清洗失败阻止写入，独立的原文按钮可绕过规则。历史、材料、同步和只读工具保留原始文字。动态模板预览另有 120 秒的一次性交付期限。
- **回贴**　`manual_panel.rs` 校验同一个面板会话和动作请求。捕获窗口只产生候选资格，输入法未知或收到组词变更不能发送。普通外部回贴要在写入和发送前核对目标、按键与剪贴板状态。配套编辑器另行验证身份和结果。用户主动点击只授权本次回贴，明确未写未发的失败后可另外按 Enter 复制，未知结果不会自行重试。
- **图文交付**　`rich_material.rs` 从有序材料一次渲染得到文字和图片位置。在 WebView 里使用 UTF-16 偏移，写入 [Windows HTML Clipboard Format](https://learn.microsoft.com/en-us/windows/win32/dataxchg/html-clipboard-format) 时计算 UTF-8 字节偏移。用户文本始终作为文字，图片重新编码为去除元数据的静态 PNG。集合保存原图并受解码预算约束。手动单图导出另走历史图片入口。

### 设备边界与故障恢复

1. **建立信任**　`lan/transport.rs` 使用 `Noise_XX_25519_ChaChaPoly_SHA256`。从[握手摘要](https://noiseprotocol.org/noise.html#channel-binding)生成 128 位核对码，双方须在 120 秒内对同一连接确认。设备档案由当前用户的 [Windows DPAPI](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata) 保护。私网地址用于连接，改址仍需相同对端密钥。
2. **首次启用**　绑定队列后，`lan/link.rs` 交换 BOUND、READY、COMMITTED、OPEN。准备状态重启时只向已绑定设备重连。本端收到合法对端 OPEN 后才首次记录 Active 并发布接纳资格。各端分别确认完成，网络异常时可暂时显示不同状态。设备档案 v2 读取旧版 Active 时降为等待互认，旧版 Paused 保持暂停且恢复后仍需核验。双方已确认并绑定后可改址或暂停。核验期间暂停会保存为 PausedPending，恢复和改址都不能跳过 OPEN。启用、恢复或重新配对时按通知序号划界，排除旧收录任务。
3. **发件**　`store/transfer.rs` 在本机历史同一事务写入许可和待发引用。应用排除设置不确定时保留待发队列，确认排除后跳过对应历史。每次非阻塞网络写入都与本机策略发布和设备暂停互斥。已选内容的策略或会话过期时断开，由新连接重新查询队首。Windows 禁止上传标记、旧记录缺少许可、收件和可识别的片羽令牌都受限。集合发送核对配对状态票据、库修订和逐项许可后，保存不可变副本。删除或编辑源集合不撤回已入队内容。配对不意味着获得 CLI/MCP 权限。
4. **收件**　按本地收到时间保存历史，按随机标识新建集合。接收序号和内容一同提交后才确认，重传不重复入库，删除不跨机传播。自动清理开启时，先提交已接纳的本机快照。关闭时按实际载荷大小预留容量。收件预留期间本机新抓取可能因容量不足被拒绝，主窗「收录诊断」显示累计次数。暂时拒收会保留对应方向的队首并退避重试，另一方向可以继续。清理接收端容量后检查队列是否下降。
5. **超时与退出**　收到集合后先关闭旧授权和动态预览，再按实际提交的 ID 和修订号提示。未确认的结果只使授权和预览失效。界面按收件事件清除动态正文与操作按钮，并丢弃跨越事件的令牌和预览正文。通知可能晚于新授权，界面会重新查询宿主，查询失败时保留撤销入口。迟到的查询结果不能覆盖新的授权或手动撤销。关闭先停止新接纳，保留已接纳快照的有效目的地供存储排空。撤销先持久化撤销意图，再核对归属、移除该配对队列。配置写入失败时退出重启可能复用旧记录，需在另一端一并暂停或撤销。备份和离线恢复不复制设备绑定和待发内容，并替换带有旧配对标识的收件标记。

集合入队时用收件端的名称、标识、图片引用和最长修订号验证空库容量。遇到旧版坏队首，可以在局域网设置中主动检查。内容损坏或用最短修订号仍无法装入空库时，可以单项移除。少数旧集合可能只在对方的修订号进位后超限。接收端在事务内用实际下一修订号核算空库，确认仍超限后回滚，沿加密连接只返回拒收类型和序号。发送端须核对本次运行中收到的专用拒收结果、不可变副本指纹和最长修订号投影，才能对这类集合提供单项移除。主窗提交确认时传入序号和指纹，存储线程在同一事务中核对当前配对、队首及内容。移除只增加跳过计数。暂时满库、未确认的错误和连接中断均保留待发副本。

## 可复核的离线检查

在仓库根目录运行。将 `PINFEATHER_TEST_DATA_ROOT` 设为已创建的本地空目录绝对路径。为基准测试预留至少 2 GiB。库和 worker 测试按[贡献指南](../../CONTRIBUTING.md)串行执行，避免并发进程影响超时结果。

```powershell
npm ci
npm run typecheck
npx vitest run src tools --testTimeout 25000
node --test integrations/jupyterlab/editor-transport.test.mjs integrations/jupyterlab/edge-extension/broker.test.mjs
cargo test --locked --manifest-path src-tauri/Cargo.toml --features test-fixtures --lib --bins --test preview_offline --test personal_history_contract --test search_contract --test worker_protocol -- --test-threads=1
cargo test --locked --manifest-path src-tauri/Cargo.toml --features test-fixtures --test preview_offline -- --ignored --test-threads=1
cargo test --locked --release --manifest-path src-tauri/Cargo.toml --test preview_search_benchmark -- --ignored --nocapture
cargo test --locked --release --manifest-path src-tauri/Cargo.toml --test advanced_search_benchmark -- --ignored --exact release_matrix --nocapture --test-threads=1
cargo test --locked --release --features test-fixtures --manifest-path src-tauri/Cargo.toml --test advanced_search_benchmark -- --ignored --exact common_prefix_deadline --nocapture --test-threads=1
cargo test --locked --release --features test-fixtures --manifest-path src-tauri/Cargo.toml --test advanced_search_benchmark -- --ignored retention_startup_deadline --nocapture --test-threads=1
cargo test --locked --manifest-path pinfeather-cli/Cargo.toml
python -B tools/cold_runs_test.py
python -B tools/measure_launch_test.py
.\tools\measure-processes.tests.ps1 -TestRoot $env:PINFEATHER_TEST_DATA_ROOT
.\tools\build-release.ps1 -Preview -OutputDir '<新的交付目录>'
```

`preview_offline` 用合成快照验证排队、写锁、关闭重试、内部来源识别和延迟读取。显式压力用例按 100、50、20、10 毫秒间隔各注入 100 条，关闭后复核 400 条内容和顺序。搜索基准核对 1k、10k 和 100k 的命中、每页摘要及顺序，保留首查、五次预热和三十次正式测量。100k 只测存储层，产品上限仍是 10k 条和 256 MiB。

高级搜索基准另留至少 5 GiB 测试空间。`release_matrix` 覆盖 1k、10k、接近容量上限的 10k 和仅供压力测试的 100k，每档 14 组。逐页核对 ID、顺序与游标，计时仅覆盖存储层首页。`common_prefix_deadline` 用 255 字符的 16 个共同前缀词查询近满库，带 `test-fixtures` 时还会通过宿主队列和截止检查重复测试。该选项仅用于测试。`retention_startup_deadline` 分别测关闭规则、开启但无须清理、启动时过期 8,000 条的宿主返回和存储就绪时间，核对收藏、载荷、标签和外键。以上均不包含 WebView、真实输入和界面渲染时间。原生测量模式仍沿用基础搜索链路，禁用普通主窗的管理与高级搜索命令。

### 真实客户端与隔离宿主

在独立工具目录准备 Node 和 `@modelcontextprotocol/inspector`。已测组合为 Node 24.22.1、Inspector 2.19.0。将环境变量分别指向 Node 程序、Inspector 启动模块和预览包的 CLI。测试会使用内存库、真实命名管道、临时令牌和隔离的客户端配置，依次核对三个直接命令、工具发现、三个工具调用与撤销后的拒绝。无需提供个人令牌或启动桌面程序。

```powershell
$env:PINFEATHER_TEST_NODE = '<node.exe 绝对路径>'
$env:PINFEATHER_TEST_INSPECTOR = '<工具目录>\node_modules\@modelcontextprotocol\inspector\clients\launcher\build\index.js'
$env:PINFEATHER_TEST_CLI = '<交付目录>\pinfeather-cli.exe'
cargo test --locked --manifest-path src-tauri/Cargo.toml --features test-fixtures --lib real_preview_client -- --ignored --nocapture
```

## 现场验证顺序

1. 用独立目录启动预览，确认暂停。手工新建集合，跨搜索加入材料，编辑副本并清理来源，重启后核对顺序和正文。用包含字面占位符的材料测试单次渲染，检查预览、复制、Markdown 文件及未套模板时授权的正文是否一致。另核对 PNG 文件、撤销和备份恢复。
2. **冷启动**　用 `tools/measure_launch.py --help` 查看显式启动参数。每轮先确认上一轮宿主、worker 和归属 WebView2 已退出，用新运行编号和两个未用路径运行一次，待主窗交互后正常退出。以 `python -B tools/cold_runs.py --pair <receipt.json> <run.ndjson>` 汇总，每轮重复一组 `--pair`，可附 `--after-reboot <运行编号>` 单列重启首次。至少十次普通启动。脚本不能证明进程退出、系统重启或真实输入，请同时保存现场记录。
3. **主窗搜索**　在测量模式中，首屏就绪后依次输入非空查询，等结果可操作。展开「搜索耗时」查看防抖、等待、IPC（含查询）和渲染分段。内存中最多保留最近 256 次，不含查询词。按测试顺序另记查询类别与数据规模，分开记录冷查询、预热和并发写入。
4. **内存**　使用 PowerShell 7 和 `--data-dir` 明确启动的隔离宿主。给 `tools/measure-processes.ps1` 提供 `-HostPid`、`-HostCreatedFileTimeUtc`（进程 StartTime.ToFileTimeUtc()）、`-Executable`、`-DataDir`、`-Scenario` 及库外新路径 `-OutputCsv`。手工分别准备 startup-stable、hidden-idle、panel-visible、after-100-copy-search、after-50-open-close。每个场景至少 60 秒，末 30 秒统计稳定值。工作集可能重复计共享页，Private Bytes 不代表物理占用，短命进程可能漏采。归属不明时保留失败原因。
5. **快捷面板与清洗**　使用测试原文、签名链接、包含 HTML 的双格式条目，核对启用、关闭、跨重启、合并、原文入口和失败不写入。用可编辑控件与密码框、提权目标、中文组词和切换焦点做正反例。分别测试单击、悬停、查看正文、键盘、拖动和重复点击。确认实际插入次数，单独记录剪贴板和输入结果。
6. **图文**　在两个实际目标应用试贴「文字、透明图片、文字」。核对支持 HTML 时的图像及顺序、只接受纯文本时的图片编号，再断网打开导出的文件。删除来源、备份恢复后重试，核对模板和未授权的只读入口。
7. **两台设备**　用两个独立数据目录，先核码不符取消，再双端逐组确认。核对各自应用排除、清洗和保留策略独立。双向复制同文、PNG 并发送集合，检查来源、重复与授权。分别关闭接收端、暂停同步、重启发送端、恢复、改址和撤销。核对排队顺序及统计，检查来件未改写剪贴板。恢复备份后须重新配对。
8. 完整 T5、真实 A5–A8、输入法和通用回贴仍须各自验收。自动化压力、浏览器模拟、既有主线现场记录都不能替代当前候选的真实桌面证据。
