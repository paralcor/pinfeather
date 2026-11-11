# 自动回贴 P1 候选

普通启动默认关闭自动回贴。候选以 `--data-dir <独立合成目录> --start-paused --enable-auto-paste-p1` 显式开启；个人入口不附加该参数。面板新增独立的“回贴原应用”按钮，结果列表中的 Enter 保持复制。选择和预览不写剪贴板；请求只提交会话、请求和历史 ID，宿主从存储读取完整 CF_UNICODETEXT。

这是候选实现说明，不能作为原生验收记录。当前首轮 4/7、T4/A1、完整 M1、T5 的历史状态不因源码、合成测试或普通构建改变。当前 C 手动路径及其历史验收见 [快捷面板手动复用](pinfeather_c_manual_stage.md)。

## 目标和动作边界

热键线程在面板获取焦点前固定顶层窗口、原焦点窗口、PID/TID、进程创建时间、普通权限和桌面。观察子进程使用同一个普通产品 EXE 的 `--auto-paste-observer-v1`，只返回身份和 UIA 元数据，不读取正文、不操作剪贴板、不激活窗口、不发送输入。该模式拒绝其他参数。

观察模式的 stdout 保持原有 Observation 或 `null`。拒绝时 stderr 另输出一条至多512字节的 schema 1 记录，包含首次失败阶段、固定原因、必要的 HRESULT 或已知数值；未调用的后续检查不补造结果。不输出正文、窗口标题、范围文本或完整 ARIA 属性。生产父进程仍将拒绝处理为无观察结果；诊断记录不参与放行。旧候选只返回 `null` 的现场不能据此追溯确定具体失败条件。

候选只考虑 C 盘 Program Files 或 Program Files (x86) 下标准 Microsoft Edge 路径、普通完整性、同输入桌面、UIA Edit、非密码、可编辑且具有 `multiline=true` 元数据的控件。身份或元数据不足、未知权限、缺少 TextEdit 接口、查询失败、范围信号矛盾或观察超时均不取得回贴资格；IMM 空值、零长度、键盘布局和用户自述均不用于放行。非空范围保守拒绝，不能据此认定当前仍在组词。其他安装路径、地址栏、VS Code、Terminal、图片和富文本自动回贴不在候选范围内。

UIA 两个范围成功且均为空仅是当前候选的准入条件。该条件在实际 Edge/provider 上能否覆盖空闲、未提交组词、提交后和控件重建，必须另行取得原生证据。既有研究中的提交后非空残留仍有效，不能将其改判通过；目前不能宣称该原生条件已可信或实际可用。

WinEvent 监视的目标切换、焦点控件变化、目标销毁和观察失败使资格失效；A→B→A 不恢复旧资格。只有本操作主动隐藏后返回原控件的预期转移可继续。主窗口或托盘打开的面板只有浏览/明确复制能力。新会话、用户隐藏/失焦和退出撤销旧操作的未发送资格，不调用暂停收录来取消回贴。

监视线程只确认已经取出并处理的验证消息所携带的 ticket；同一监视器只允许一个在途验证，请求投递失败、超时或计数回绕均拒绝。已处理的粘性失效状态随操作令牌进入存储队列，写入前和 EmptyClipboard 前均复核。持有宿主状态锁或剪贴板锁时只读原子状态，不等待监视线程；这不证明尚未投递的外部事件已经处理。

观察失败后可另输出 schema 1、kind=auto_paste_watch_check 的一条限长诊断。reason 固定为 watch_missing、watch_not_ready、watch_invalid、watch_stopped、validation_unavailable、post_failed、ticket_exhausted、ack_unconfirmed、policy_invalid 或 snapshot_only。前九项来自同一次原有检查；snapshot_only 只复制已处理缓存，不额外投递验证请求。validation_unavailable 仅表示 try_lock 未取得锁，不证明发生了并发自竞争；ack_unconfirmed 也可能因停止/失效提前结束，不等于独立证明等待满 100ms。

其余固定字段为 flags（ready=1、invalid=2、stop=4）、policy 的低四位、invalid_source，以及首个策略撤权事件的 event/relation/object/child/previous_policy/next_policy。event 仅为 none/foreground/focus/destroy；relation 仅为 none/panel/target/other/target_other_control/target_process_other_window；object 仅为 none/window/client/caret/other，child 仅为 none/self/nonself。invalid_source 仅保留首个原生失效锁存类别，不含原始错误文本。首次事件侧记在策略 CAS 成功后发布，可能略迟于策略位；不同原子字段不是全局原子快照，none 不证明未发生事件。这些分类不能证明 UIA 导致了事件，也不自动放宽重复焦点或对象销毁规则。

当最终观察仅在 return_watch 因 policy_invalid 拒绝，且首个撤权事件为焦点事件时，可进行一次仅用于诊断的事件对象快照查询。hook 只在首次撤权时保存原始 HWND/object/child，不调用 COM；该元组一次发布后不覆盖，未完成发布则不可读取。取消或共同截止已到时不启动查询。独立的同 EXE `--auto-paste-event-diagnostic-v2` 模式拒绝其他参数，不初始化产品或存储；先等宿主完成单进程、关闭即终止的 Job 归属，再由精确 stdin 握手开始读取本子进程环境中的限长版本化元数据请求。请求、响应和子进程环境键配对为 v2，旧诊断 v1 入口及帧拒绝，不影响原 `--auto-paste-observer-v1`。标识符不进入命令行或诊断输出。

查询前后须核对原普通权限、同桌面、标准 Edge 原生目标身份；事件窗口仍须属于该目标根窗口和进程。AccessibleObjectFromEvent 返回的 child 原样交给 ElementFromIAccessible，不以当前焦点元素替代无法转换的事件。只比较有界、不解析内部结构的 RuntimeId，不读取名称、标题、正文或值。即使得到 same_runtime_id_snapshot，也只表示查询时的身份比较，不证明事件生成时的对象归属或同一实例生命周期；身份复用、A→B→A、销毁和重建的既有撤权不被清除。

宿主 stderr 可额外输出 schema 2、kind=auto_paste_event_identity，包含 status、可空 i32 hresult 及必填的细节字段，整行含换行仍至多 512 字节。status 为 same_runtime_id_snapshot、different_runtime_id_snapshot、target_mismatch、event_owner_mismatch、com_unavailable、accessible_unavailable、child_unsupported、automation_unavailable、bridge_unavailable、runtime_id_unavailable、focus_mismatch、target_changed、unknown，或由宿主管理的 event_unavailable、cancelled、deadline、spawn_failed、timed_out、unreaped、malformed_response、busy、disabled。子进程响应不能伪装宿主管理状态；未知字段、类型、状态、矛盾成功错误码和超限响应不转发。原观察子进程的 stdout 契约及全部 V1 UI 枚举不变。

细节为 control_type（unknown/edit/document/pane/group/window/other），以及 event_has_focus、event_matches_focus、focused_matches_bound、focus_stable、event_pid_matches_target（各为 true/false/null），另有可空 i32 detail_hresult 保存首次失败的辅助查询。null 表示未取得事实，不转换为 false。即使事件 RuntimeId 与绑定不同，也会查询当前焦点、比较事件与焦点元素、比较焦点 RuntimeId 与原绑定，再取得一次焦点比较稳定性。辅助查询失败不丢掉已取得的其他快照事实；不同字段逐次采样，不是全局原子快照。focus_stable 只比较这两次焦点采样，不能排除中途变化或标识符复用。新事件诊断输出 ABI 为 44 字节、4 字节对齐，不改变下面的监视检查诊断 ABI。

该诊断复用同一等待／终止／确认回收机制，响应类型与准入观察分开；最多等待 600ms 且不超过本操作共同截止，不重试，不读取存活子进程的输出。未确认回收时保留所有权并停止后续诊断，退出清理必须同时确认两类观察进程收尾。诊断结果不成为 Observation、不返回准入资格，也不恢复原操作的发送权限。

cancel_requested/deadline_elapsed 是日志时读取的取消标记和自身时钟，不再次调用 TargetValidity；它们不等于用户取消意图或失败瞬间的完整状态。新增 C++/Rust 40 字节、4 字节对齐的内部输出结构随同一 EXE 编译，旧布尔入口保留；元数据不能改写原布尔结果。仅失败的观察在检查结束并释放验证锁后输出，不记录完整事件流或任何 PID/HWND/控件实例 ID、正文、标题、路径；未知 ABI 枚举只输出 diagnostic_unavailable，不回显原值。每行仍不超过 512 字节。

宿主协调器最多接纳每会话一次回贴，不自动重试。完整历史写入复用现有存储队列、writer 和来源登记。成功 OpenClipboard 后、EmptyClipboard 前，在同一剪贴板锁内复核取消和接纳时的 sequence。写锁内取得的记录只证明当时的写入身份，不作为完成回执。首次 CloseClipboard 成功后，writer 只读重新开锁，先核对 owner、关闭后的 sequence 和一次性内部 marker，再逐块比较完整原始 CF_UNICODETEXT 字节；包括首个 NUL 后的存储字节，不做换行或文本归一化。分配区多出的字节必须全零，总读取范围不超过既有 2 MiB 上限。短数据、超限或读取故障均不放行。

确认读取和关闭均成功，且关闭后 owner、sequence 仍与本次确认一致，才签发完成回执。确认失败不重试、不改用最新序号补签，也不把未证实的序号登记为内部来源。完成回执签发后的各次检查仍严格核对 marker、owner、sequence；变化即取消，不覆盖新复制、不恢复旧内容。迟到的已接纳 writer 可以完成这段只读确认并登记已证实的内部来源，其回执不恢复已取消或终态操作的发送资格。本次回贴持有内部复制租约，直到已接纳 writer 结束和操作结束，其他片羽复制不能穿过它。

回执核验先在剪贴板锁内比较预期 owner 和 sequence，再读取内部 marker；身份已变化时不读取外部来源的 marker。核验分别返回匹配、确认变化或无法确认，后两者均禁止发送。打开、读取或关闭失败不伪报为确认变化；无法核验以 `clipboard=unknown`、`reason=clipboard_check_unknown` 返回。同一候选的前后端共同识别该原因值，旧前端严格拒绝未知原因，不能混用候选静态资源。

协调动作使用共同 3 秒截止，激活等待至多 300ms，修饰键和触发键释放等待至多 500ms。同步原生剪贴板调用无法据此保证在 3 秒内返回；迟到 writer 保留资源所有权，未收尾时不能宣称已正常退出，也不能恢复发送资格。至多请求一次 SetForegroundWindow；恢复前的监视确认返回后、激活请求前再次核对取消、共同截止和已处理的粘性目标状态，等待期间失效则不请求激活。该复核不使取消与原生调用成为原子操作。实际前台/焦点不符即取消；不修改前台锁、不 AttachThreadInput、不强制 KeyUp。Ctrl+V 通过一次 SendInput 提交四事件，分别保留零、部分和完整发送事实，不补发。部分或无法确认的输入结果使当前进程后续自动回贴关闭。

结果独立表达剪贴板和输入事实。完整发送只显示“已发送粘贴指令，请在目标应用确认”，不显示“已粘贴成功”。隐藏后的结果由宿主持有，主窗口的“查看最近回贴状态”可读取；错误不抢回目标焦点。旧宿主没有 V1 能力时按钮禁用，明确复制接口保持原契约，数据库 schema 不变。

已复制但未发送时，界面显示现有原因的保守含义，例如原应用恢复或目标核验未通过、无法确认目标权限或输入状态、操作取消、按键释放等待或截止检查未通过。`input=zero` 单独显示“系统未接收粘贴输入”，不将其等同于从未调用输入。没有保留原因的旧候选通用提示不能用于追溯区分这两种结果。

每个已接纳操作收尾时，宿主 stderr 至多输出一行不超过 512 字节（含换行）的 JSON：`schema=1`、`kind=auto_paste_attempt_result`，以及 `stage`、`clipboard`、`input`、`reason`。阶段固定为 entry、clipboard_baseline、writer_acquire、initial_observation、write、after_write、initial_receipt、hide、restore、key_release、final_observation、final_receipt、ready_to_send、send_gate 或 input_dispatch；其余三项沿用该操作的剪贴板/输入事实枚举和固定原因值，原因可为 null。不包含正文、标识符、窗口/控件数据、标题或路径，不额外调用 UIA、剪贴板、焦点或按键查询。该记录描述已接纳操作的局部结果，旧操作被新会话替换时不代表当前会话状态。

终态先登记，再在状态锁、发送锁和剪贴板锁之外输出诊断；写出失败保留原结果，不重试。记录只供人工读取，不参与准入或恢复资格；缺失记录不能证明没有执行。阶段标明停止位置，不证明其中某个原生调用的具体失败原因。V1 请求/状态字段、原因值和观察模式 stdout 契约不变；旧版本无此诊断，不需要数据迁移。

最终观察内部另有两类固定宿主诊断：`auto_paste_observation_check` 含 `stage` 和 `observed`，阶段为 entry_cancel、entry_watch、entry_binding、cached、sample、return_binding、return_watch、return_cancel 或 observed；`auto_paste_observer_attempt` 含 `outcome`，值为 unavailable、disabled、busy、deadline、spawn_failed、timed_out、unreaped、response_none 或 observed。前者标明原有短路守卫的位置；后者标明观察进程的管理结果。`observed=true` 只表示返回了原有观察值，Unknown/Composing 保持原样，仍由既有准入规则拒绝。entry_cancel 同时覆盖取消令牌中的截止与粘性目标失效，不能据此认定用户主动取消。

父进程在确认观察子进程退出并回收后，至多读取 513 字节 stderr 以识别超限；仅重编码完整、无多余/重复字段的既有 schema 1 拒绝记录。stage 和 reason 必须在编译时名单中，hresult/observed_value 必须显式为 null 或 i32；element_pid 的 observed_value 在验证类型后置空，不转发原始进程号，其他既有类型/布尔数值保持原样。未知字符串、错误类型、缺字段、读取故障或超限均不原样转发。所有宿主诊断行均不超过 512 字节，不输出正文、窗口/控件实例标识、标题或路径。stdout 的 Observation/null 仍是唯一观察输入，诊断不会使 null 获得资格，也不替代合法 stdout。

子进程本身在写入前限制 stdout 为 4096 字节、拒绝 stderr 为 512 字节；父进程不增加管道读取线程，也不在存活进程上等待管道 EOF。观察仍受原 600ms/共同截止约束，超时终止并确认回收，未回收保留原进程并关闭能力。新增元数据不额外刷新 UIA、watch、焦点或按键状态，不改变原守卫检查顺序、次数和返回值；只读缓存和自身时钟用于失败侧记，不参与放行。缺失子进程诊断不能证明 UIA 已通过。旧候选丢弃的 stderr 不能从新记录追溯补造。

观察进程至多一个在途，宿主超时终止并等待回收；未确认回收时保留资源并关闭能力，不创建替代进程。目标监视租约随迟到 writer 保留至收尾，终态协调器不再持有令牌。退出先封闭接纳和发送，再使用既有共同截止回收热键、观察/协调器、writer 和存储队列；存储收尾后再次核对回贴资源，保留各阶段错误。未完成回收保持退出失败，重启不重放。

## 证据层

确定性合成测试可以验证生产协调器、真实存储/writer 队列、严格解析、纯监视转移策略和前端手势。私有线程消息队列测试复用生产消息消费与验证投递路径，不安装 WinEvent hook。普通离线 release 构建可以证明产品包含这些接线。它们都不证明 WinEvent 实际投递、UIA/provider 的 IME 语义、前台恢复、按键可观测性、SendInput 或目标消费已经通过。

关闭写锁后的序号变化本身不能证明内容来自外部，也不能证明来自系统格式处理。完成确认只证明观察到的 owner、一次性 marker 和原始 Unicode 字节一致；不能排除其他格式在回执签发前发生变化。最终检查到系统输入分发之间、剪贴板检查到目标应用读取之间，仍存在无法跨应用原子化的竞态。不得宣称绝对消除了错贴风险。

## 后续最小原生验收（本轮不执行）

必须另外取得启动确切候选、独立合成库、Edge 合成 textarea、观察模式和系统剪贴板/输入的现场授权。用户手动准备和操作，先固定 EXE/SOURCE/CHECKS、Windows、Edge、WebView2 和 IME 版本。不得连接个人库或个人入口。

1. 首先只读核对观察模式：用户手动将焦点放在合成 textarea，分别准备空闲、未提交微软拼音、提交后、重建控件。观察只输出身份/范围状态元数据，禁止正文采样。确认与当前控件绑定、未提交组词绝不返回空闲，重建撤销旧资格。任何未知或矛盾均停止输入阶段，保留原生准入未验。
2. 上述准入取得可信证据后，用户启动候选 flag 和独立合成数据目录，主动收录唯一无害标记及长于预览的多行纯文本。保持目标原 textarea，Ctrl+Alt+V 唤出，浏览/选择不产生写入，再独立点击“回贴原应用”。人工核对完整文本只插入一次；宿主完整发送不替代该人工判定。
3. 用户分别检查中文搜索/候选结束手势、列表 Enter 仍复制、重复动作、切另一窗口/另一 textarea、A→B→A、关闭/重建控件、外部新复制、按键未释放及退出。未提交组词时热键不得取得回贴资格；主窗口打开面板只有明确复制。对不易人工命中的精确竞争使用既有离线 barrier 证据，不靠现场碰时机。
4. 检查隐藏后主窗口可读取本次状态，失败不抢回焦点，退出后无迟到发送或重放。部分输入或无法确认回收的故障注入仍需单独有界范围，不默认运行 helper 或修改系统设置。

出现错窗口/错控件插入、无独立动作即写入、候选非预期提交、重复发送、残留修饰键、外部新复制被覆盖、进入个人实例/数据、结果误报成功或无法确认自有资源停止，立即停止；不自动重试、不恢复旧剪贴板、不重启个人实例。

## 发布入口检查

`--release` 只选择 Rust 优化配置，不会自动启用 Tauri 的生产资源协议。构建候选前先生成当前前端 `dist`；直接使用 Cargo 时必须显式执行 `cargo build --release --features tauri/custom-protocol --manifest-path src-tauri/Cargo.toml --bin pinfeather`。省略该 feature 会使本配置使用开发地址并生成空嵌入资源；将 `dist` 复制到 EXE 旁不能补救。

前端构建后执行 `npm run verify:release-assets`，在 release 配置中构造真实生成的 Tauri Context，确认生产协议、嵌入入口及其引用的 JS/CSS 存在，并核对 JS/CSS 与当前 `dist` 字节一致。该检查不创建 App/WebView，不等于桌面渲染验收。候选的源码、前端构建、实际 feature 集和 EXE 哈希必须一起登记；原生试验使用通过此检查的同一组输入。发布导航白名单保持原规则。
