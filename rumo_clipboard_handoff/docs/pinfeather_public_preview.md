# 片羽公开预览开发基线

当前阶段允许在通用自动回贴尚未完成现场验收时，先开发单机材料整理与只读协作。首轮 T4–T6 的现场要求继续有效。历史文档中的“后置”说明适用于当时的单机原型。功能完成情况以分支提交和验证记录为准。

## 设计取舍

| 主题 | 本阶段约定 | 依据 |
| --- | --- | --- |
| 快捷面板 | 沿用主线 Enter 复制，配套编辑器保留原有显式回贴。通用回贴留在独立分支 | 自动回贴分支改变 Enter 的含义，尚缺真实桌面验收 |
| 材料 | 文字、链接和代码按加入顺序保存副本，重复项独立，编辑、清空历史不影响已保存集合。PNG 独立导出 | 收藏依赖历史，无法承担长期独立编辑 |
| 存储 | 数据库版本 4。保留 v3 集合和模板，新增按历史 ID 关联的标签、保留规则和连续复制设置。恢复后两个自动开关均关闭 | 原备份是整库快照，同库存储避免两个文件恢复时版本错配 |
| 渲染 | 纯文本按两个换行符连接，保留 Markdown 原文。动态值在用户主动预览时取一次，插入内容不再解析 | 不运行脚本。剪贴板变量必须主动读取。复制或导出消费同一次预览，动态结果不会开放给只读工具 |
| 授权 | 桌面端主动开放一个已保存集合的纯文本快照。凭证仅在本次进程有效，修改材料库、撤销或退出后关闭 | 后台工具无需接触历史数据库。恢复备份不会复活旧授权 |
| 协作 | 独立控制台程序通过本机管道向宿主请求，CLI 和 MCP 只能列出、读取或返回授权快照的 Markdown | 进程启动和协议握手不足以证明读取权限 |

## 验收边界

单机验收沿用[验收计划](pinfeather_acceptance_plan.md)的分级证据。自动化验证使用合成数据、模拟写入器和一次性目录。真实桌面、跨设备、常驻内存及冷启动交互证据单列，不能用模拟结果替代。预览候选包只在本地交付。Windows x64 便携包的启动、备份、退回和临时授权见[预览指南](../../PREVIEW.md)。

## 实现与取舍

- **保存和交付**　`store/library.rs` 在同库保存带修订号的有序快照，更新须与当前修订号一致。用完整文本副本换取来源删除后仍可使用的能力，按记录和总字节限制增长。单条历史、合并及追加前核对正文、预览和 Unicode 格式。升级、恢复或启用自动清理时，启动前会逐条校验历史。关闭自动清理的现有 v4 库无需在普通启动时扫描全文。
- **只读范围**　宿主只向当前 Windows 登录会话开放本机命名管道，每次请求都需有效令牌。授权只覆盖一个已保存、未应用模板的集合快照，避免把临时参数和无关历史一并交给工具。客户端不打开数据库。材料库写入请求在入队前撤销授权，回执丢失时也按已撤销处理。撤销无法收回已经传出的字节。
- **MCP**　独立的 `pinfeather-cli` 使用 `rmcp 3.13.0`。测试覆盖 2024-11-05 与 2025-11-25 协商、参数错误、授权失效、背压和取消。每条输入至多 64 KiB，一个请求执行中时最多再排队八个请求。关闭输入后最多等待六秒排空，未完成时以非零状态退出。
- **预览入口**　`--preview-data-dir` 独占参数，强制新实例暂停，拒绝已有联接和指向其他文件的硬链接。开发和历史恢复继续使用 `--data-dir`。使用试验目录时先检查本地路径，避免与日常库共用文件。

### 日用功能与原方案的取舍

- **历史管理**　自动清理默认关闭。暂停并等待队列清空后，先核对预览，再按一次性凭据应用。收藏受保护，集合保持独立。启用后的启动清理和入库淘汰由存储线程执行。删除事件使前端移除失效的选择和待合并项。标签保存在历史库中，支持条目编辑和全局改名。恢复流程详见[个人历史](pinfeather_personal_history.md)。
- **启动**　读取排除设置和启动偏好后，存储线程先与宿主确认，再以只读方式核对已有的非空库。进入读写阶段和提交旧库升级前都会核对退出状态。超过 3 秒仍在检查时，主窗可在暂停状态下等待，完成后须手动开启收录。未确认排除设置和启动偏好的超时仍然阻止收录。启动时若要淘汰记录，在同一写事务复核历史、按精确 ID 分批删除，提交前与退出互斥判定，退出先获准则回滚。
- **图片**　工作进程识别受支持的打包 DIB 和 DIBV5，解码校验后转成 PNG，沿用既有载荷、预览与导出接口。显式复制附带兼容位图。超限和不支持的编码不进入图片库。需要在真实来源和目标应用中另测透明度及格式选择。
- **搜索**　普通查询保留字面子串语义。主窗支持最多 16 个词的全部或任一匹配、短语、标签、来源、类型与本地日期。SQLite 连接注册只供直接 SQL 使用的确定性函数，按行至多做一次 ASCII 小写折叠，词项逐个绑定。短中文词和特殊符号沿用字面匹配，本轮不增加 FTS5 持久索引。宿主给排队和查询共用 5 秒时限，过期时存储线程跳过请求或由 SQLite 进度回调中断扫描。
- **视图**　主窗与快捷面板按页加载，用可见区域附近的行控制 DOM 规模。外观、密度和布局保存在 WebView 本地偏好中。集合看板复用带修订号的材料库，跨列移动与复制一次提交。标签仅属于历史。
- **连续复制**　默认关闭。用剪贴板变化序列、进程、窗口、格式和内容判断，间隔为 180–1500 毫秒，无需键盘监听。[Windows 枚举](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-enumclipboardformats)也包含[可转换格式](https://learn.microsoft.com/en-us/windows/win32/dataxchg/clipboard-formats)。有已保存的 Unicode 正文时允许附带 CF_TEXT、CF_OEMTEXT 和 [CF_LOCALE](https://learn.microsoft.com/en-us/windows/win32/dataxchg/standard-clipboard-formats)，有已保存的 PNG 时允许附带 CF_BITMAP 和 CF_PALETTE。两次遗漏集合须相同，其他遗漏和图片读取重试均跳过自动收藏。最近一次自动收藏可在主窗提示中撤销。自动收藏不改变显式复制或回贴。
- **文本处理**　清洗和动态模板仅在普通主窗主动触发，预览最多保留 120 秒，核对后消费一次。剪贴板变量走单次受限文字读取，按来源与隐私规则拒绝不确定的读取。暂停收录时的主动读取仍需单独点击。原文、自动收录和只读接口不套用这些规则。变量与支持范围见[试用指南](../../PREVIEW.md)。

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
5. 完整 T5、真实 A5–A8、输入法和通用回贴仍须各自验收。自动化压力、浏览器模拟、既有主线现场记录都不能替代当前候选的真实桌面证据。
