# 自动回贴 P1 候选

**现行预览行为**　普通预览从合格目标用热键打开面板后，列表 Enter 可回贴纯文本，单击回贴须在「面板操作」中另行开启。目标不合格时，列表 Enter 仅复制，单击只预览。输入法未知不得发送。请按[当前预览指南](../../PREVIEW.md#快捷面板)和[现场验证顺序](pinfeather_public_preview.md#现场验证顺序)验收。下文保留 P1 早期候选的实验入口、约束和历史记录。

### P1 早期候选

普通启动默认关闭自动回贴。候选以 `--data-dir <独立合成目录> --start-paused --enable-auto-paste-p1` 显式开启；个人入口不附加该参数。面板新增独立的“回贴原应用”按钮，结果列表中的 Enter 保持复制。选择和预览不写剪贴板；请求只提交会话、请求和历史 ID，宿主从存储读取完整 CF_UNICODETEXT。

这是候选实现说明，不能作为原生验收记录。当前首轮 4/7、T4/A1、完整 M1、T5 的历史状态不因源码、合成测试或普通构建改变。当前 C 手动路径及其历史验收见 [快捷面板手动复用](pinfeather_c_manual_stage.md)。

## 无发送会话检查入口

私有模式 `--auto-paste-session-check-v1 --profile-dir <本轮独立目录> --grant-file <同级 SESSION-CHECK-GRANT.json>` 与普通 Host、worker、observer 和 event-diagnostic 互斥，拒绝额外或重复参数。它单独装配 Tauri：复用生产 quick-panel 窗口工厂、PanelSessions、真实 App 组件和 NativeSession，向 App 显式注入内存合成条目及不可用的设置、驻留适配。它不启动 HostRuntime、数据库、收录管线、普通命令表、writer 或输入发送端；正常启动仍使用原有装配。

入口只注册 `session_check_v1`。请求使用严格的 schema 1，支持 status、arm、panel_ready、return、cancel、exit；除 status 外须匹配当前 generation，面板请求还须匹配真实 caller 与当前 session。arm 只允许主窗口，panel_ready/return 只允许 quick-panel；return 另需 request_id。前端 JS 标记只选择展示，必须取得后端能力响应，错误时不回落到普通 Host。合成列表、正文和计数不代表真实历史数据。

启动前必须有本轮明确授权；启动后须另有匹配新实例的准备就绪，不能沿用历史轮次。授权文件要求 schema=1、mode=no_send、owner_session、round_id、scope_sha256、candidate_sha256、profile_dir、authorized=true、prepare_ready=false、非空 authorization_source，以及 Unix 秒 issued_at/expires_at；有效期最多270秒。owner 必须同时匹配 CODEX_THREAD_ID 与 CODEX_SESSION_ID；scope 和任务目录分别匹配 PINFEATHER_SESSION_CHECK_SCOPE_SHA256、PINFEATHER_SESSION_CHECK_SCOPE_DIR，候选哈希匹配当前 EXE。目录边界先于文件访问核对，路径拒绝重解析点，profile 必须不存在。

入口用 create_new 写 SESSION-CHECK-CONSUMED.json，再创建独立 WebView profile；窗口和控制器装配后写 SESSION-CHECK-PAGE.json，公布 generation。本轮新就绪另写 SESSION-CHECK-READY.json，字段为 schema=1、owner_session、round_id、scope_sha256、generation、prepare_ready=true、非空 readiness_source。缺少、过期、错实例或授权被改动时不能启用热键、捕获或返回。启动和每次动作都不会自动生成就绪文件。

用户先在 Edge 打开聊天提供的固定合成页，确认目标 A 已准备好，再确认本轮新就绪、点击启用并手动按生产 Ctrl+Alt+V 捕获一次。真实面板中独立的“返回原目标并验证”动作只调用原 begin_return、隐藏、restore、按键释放检查和 observe；操作截止取原3秒预算与本轮剩余有效期的较小值。一次返回意图在派发前消费，确认丢失、迟到就绪、取消或终态都不能重置它。原有策略、身份映射、粘性撤销及观察协议不变；本模式没有复制或回贴能力。

私有会话控制器向宿主 stderr 另写 `schema=1`、`kind=session_check_lifecycle` 的有界阶段记录，字段为 `stage`、`outcome`、`elapsed_ms`、`active_elapsed_ms`。stage 固定为 `arm_accepted`、`hotkey_registered`、`hotkey_capture_accepted`、`capture_finished`、`panel_show_requested`、`panel_show_finished`、`terminal`，每轮每阶段至多尝试写一次，每条含换行最多256字节。outcome 只取固定分类：accepted、registered、captured、shown 或既有终态类别；未知终态只写 unknown。捕获或准备失败保留原 capture_failed 且不请求显示面板，显示失败保留 gui_failed，原生会话仍由原外层变量持有至既有回收步骤。

`elapsed_ms` 从控制器创建时的本地单调时钟计起；`active_elapsed_ms` 从首次成功预留 Arm 后的诊断观测点计起，尚无该点时为 null。两者在2073000毫秒饱和，不参与权限、截止或状态判断。Arm/Capture 记录说明动作预留已接纳，不保证后续排队成功；跨线程写入顺序不是原生事件全序。终态记录沿用实际 outcome，不提供回贴权限或证明资源已回收。写入失败不重试，不改变结果；同步诊断 I/O 仍可能影响环境与耗时，不能据此承诺无观测影响。记录不含正文、标题、身份、路径、句柄或按键，不增加 UIA、焦点、进程查询、订阅或线程。

该 kind 仅由私有会话宿主产生，普通产品、observer 子进程协议、IPC、收据和既有诊断记录不变。按 kind/schema 分流的新读者才解释它；旧任务包装器仅保存原 stderr 文本，不要求该记录存在，旧产物缺记录保持未知。主窗口保留原始结果类别，并另显示中文解释；这些文字不推断缺失的控件原因，也不允许重试已消费轮次。

焦点证据私有模式完成既有资源收尾后、发布终态界面前，以只创建一次的方式写入同目录 `FOCUS-EVIDENCE-RESULT.json`，最多8192字节。外层为 `schema=1`、`kind=focus_evidence_result`，含与CLOSED相同的owner/round/scope/candidate、generation/nonce、父进程与监视进程实例绑定，以及恒为false的authorizes_paste。result只含phase、outcome、resources_closed、focus_evidence和cleanup，不持久化面板错误文本、标题、正文或额外控件身份。记录保留原始拒绝、未知证据和回收事实；写入失败不改写已发生的结果，缺失或截断不能验收，原CLOSED3与IPC协议不变。

维护的PowerShell监视器在主进程退出、持有句柄至退出、关闭收据和最终范围内进程数检查后，另返回observation_assessment。它严格校验终态报告字段、类型和本轮实例；只有进程检查通过、phase=closed、原生outcome=observed_no_send、焦点证据recorded/complete_local且注销与资源回收确认时，observation_checks_passed才为true。回收通过但捕获失败、旧候选缺报告、遗留SDK的completed/ready、内层失败/overflow/pending、未知或错实例均不能据此成为观察通过。缺失或非法报告为unknown，已知检查失败为not_passed；原monitor_failed/资源事实不因观察拒绝被抹掉。p1_accepted与authorizes_paste始终false；一次无发送观察通过不代表控件连续性、IME矩阵或真实回贴验收通过。

新候选与维护监视器共同发布。旧监视器可以忽略新增文件，但不能给出新观察判定；新监视器读取旧候选时因缺报告保持unknown。终态文件是在本轮检查时形成的历史结果，不延长授权、不允许复用已消费轮次，也不使检查与原生执行成为原子操作。

成功结果只名为 observed_no_send，authorizes_paste 恒为 false。结果仅含阶段、固定分类、局部观察布尔和资源回收事实，不含句柄、进程号、RuntimeId、正文或窗口标题。局部观察不能证明控件在整个生命周期内连续相同，也不能外推为正常产品的完整 UIA 事件序列或 P1 验收。

私有返回编排结束后另向 stderr 尽力写一行 schema=1、kind=session_check_return_diagnostic 的分类日志，只含 schema、kind、stage、outcome，含换行最多256字节。stage 为首次终止的 entry_cancel、begin_return、pre_hide_cancel、hide、pre_restore_cancel、restore、released、pre_observe_cancel、observe、post_observe_cancel、eligibility、identity 或 observed_no_send。outcome 保持原 cancelled、gui_failed、refused 或 observed_no_send；例如恢复失败只报告 stage=restore/outcome=refused，不额外探测失败原因。cancel 阶段表示既有取消令牌有效性检查未通过，可能包含截止或目标粘性失效，不能据此认定用户主动取消。日志不包含身份、正文、按键值或新权限，写入失败不改变原结果。它是新 stderr 记录类型，不改变 IPC、UI 结果、关闭收据或 observer/event 协议；任务包装器按本轮进程归属保存日志，新读者须检查 kind/schema。旧候选缺记录或未执行到该编排时保持未知，不能追溯补造阶段。此分类不证明内部 WinEvent/UIA 拒绝原因，也不参与放行。

退出先停止接纳、取消、回收热键及 NativeSession，再运行现有平台清理并隐藏面板。任一清理或关闭收据失败均保持 retained_blocked，不能自动重开本轮。SESSION-CHECK-CLOSED.json 记录 authorized=false、prepare_ready=false、retry_allowed=false 和实际资源结果；原授权文件保留，其 consumed 标记与已有 profile 阻止复用。WebView profile/cache 和收据会写磁盘，保留供核对，不自动清理。

离线单元测试、组件测试和 release 资源检查不创建 Tauri/WebView，不代替真实启动、热键、WinEvent/UIA 或退出回收验收。原生执行仍须独立授权和该轮新就绪。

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

宿主先接纳一次请求并取得 writer 租约，再隐藏面板、恢复目标、等待触发键释放，随后取得返回后的新鲜目标与 IME 观察。目标、权限或 IME 未通过以及恢复、取消、截止失败均在首次剪贴板写入前停止；捕获时的绑定缓存不能代替这次核验。写入后仍核对完成回执、再次观察目标与 IME，并执行原有收据及发送前守卫。上述恢复、目标/IME核验、取消或截止失败保持 clipboard=not_written；写入入口发现外部 sequence 变化时仍报告 changed，保留外部内容且不执行本次写入。写后失败独立保留实际剪贴板事实；不会因新顺序放宽 IME 或目标规则。

宿主协调器最多接纳每会话一次回贴，不自动重试。完整历史写入复用现有存储队列、writer 和来源登记。成功 OpenClipboard 后、EmptyClipboard 前，在同一剪贴板锁内复核取消和接纳时的 sequence。写锁内取得的记录只证明当时的写入身份，不作为完成回执。首次 CloseClipboard 成功后，writer 只读重新开锁，先核对 owner、关闭后的 sequence 和一次性内部 marker，再逐块比较完整原始 CF_UNICODETEXT 字节；包括首个 NUL 后的存储字节，不做换行或文本归一化。分配区多出的字节必须全零，总读取范围不超过既有 2 MiB 上限。短数据、超限或读取故障均不放行。

确认读取和关闭均成功，且关闭后 owner、sequence 仍与本次确认一致，才签发完成回执。确认失败不重试、不改用最新序号补签，也不把未证实的序号登记为内部来源。完成回执签发后的各次检查仍严格核对 marker、owner、sequence；变化即取消，不覆盖新复制、不恢复旧内容。迟到的已接纳 writer 可以完成这段只读确认并登记已证实的内部来源，其回执不恢复已取消或终态操作的发送资格。本次回贴持有内部复制租约，直到已接纳 writer 结束和操作结束，其他片羽复制不能穿过它。

回执核验先在剪贴板锁内比较预期 owner 和 sequence，再读取内部 marker；身份已变化时不读取外部来源的 marker。核验分别返回匹配、确认变化或无法确认，后两者均禁止发送。打开、读取或关闭失败不伪报为确认变化；无法核验以 `clipboard=unknown`、`reason=clipboard_check_unknown` 返回。同一候选的前后端共同识别该原因值，旧前端严格拒绝未知原因，不能混用候选静态资源。

协调动作使用共同 3 秒截止，激活等待至多 300ms，修饰键和触发键释放等待至多 500ms。同步原生剪贴板调用无法据此保证在 3 秒内返回；迟到 writer 保留资源所有权，未收尾时不能宣称已正常退出，也不能恢复发送资格。至多请求一次 SetForegroundWindow；恢复前的监视确认返回后、激活请求前再次核对取消、共同截止和已处理的粘性目标状态，等待期间失效则不请求激活。该复核不使取消与原生调用成为原子操作。实际前台/焦点不符即取消；不修改前台锁、不 AttachThreadInput、不强制 KeyUp。Ctrl+V 通过一次 SendInput 提交四事件，分别保留零、部分和完整发送事实，不补发。部分或无法确认的输入结果使当前进程后续自动回贴关闭。

结果独立表达剪贴板和输入事实。完整发送只显示“已发送粘贴指令，请在目标应用确认”，不显示“已粘贴成功”。隐藏后的结果由宿主持有，主窗口的“查看最近回贴状态”可读取；错误不抢回目标焦点。旧宿主没有 V1 能力时按钮禁用，明确复制接口保持原契约，数据库 schema 不变。

已复制但未发送时，界面显示现有原因的保守含义，例如原应用恢复或目标核验未通过、无法确认目标权限或输入状态、操作取消、按键释放等待或截止检查未通过。`input=zero` 单独显示“系统未接收粘贴输入”，不将其等同于从未调用输入。没有保留原因的旧候选通用提示不能用于追溯区分这两种结果。

每个已接纳操作收尾时，宿主 stderr 至多输出一行不超过 512 字节（含换行）的 JSON：`schema=1`、`kind=auto_paste_attempt_result`，以及 `stage`、`clipboard`、`input`、`reason`。阶段固定为 entry、clipboard_baseline、writer_acquire、hide、restore、key_release、initial_observation、write、after_write、initial_receipt、final_observation、final_receipt、ready_to_send、send_gate 或 input_dispatch；其余三项沿用该操作的剪贴板/输入事实枚举和固定原因值，原因可为 null。不包含正文、标识符、窗口/控件数据、标题或路径，不额外调用 UIA、剪贴板、焦点或按键查询。该记录描述已接纳操作的局部结果，旧操作被新会话替换时不代表当前会话状态。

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


### 同来源焦点缓存证据：离线实现边界

新增私有 focus-evidence-v1 父模式和独立 evidence child，严格版本化 Start/Ready/Stop/Final 私有管道。父 owner 拥有单子进程 Job、绝对截止和终态；未确认回收时保留归属，不补开。当前授权外层 schema=4、mode=focus_evidence_no_send，独立 global_cache_authorized、精确三字段清单、显式分阶段 timing 和必需 monitor 实例；旧 no_send 文件与旧 READY 不能开启新能力。独立 FOCUS-EVIDENCE-READY schema3 绑定 owner、round、scope、candidate、当前 generation、父实例、nonce、monitor 实例和快照序号。JS marker 仅路由界面，原生私有 command 核对真实装配能力。

C++ 适配只使用同一 MTA 的缓存请求，TreeScope_Element、RawView、AutomationElementMode_None，无 patterns。全系统焦点 sender 会缓存 ProcessId、RuntimeId、ControlType；回调先读缓存 PID，非目标不再提取其 RuntimeId/ControlType，不导出任何原始身份。缓存异常成为 Unknown，不回退 Current、MSAA 或遍历。队列 64 条/32KiB 仅约束本地复制，不约束 UIAutomationCore。Seal 先关闭接纳；先前取得许可的读取可以结束，不能在 Seal 后入队。handler 遵守 COM 引用寿命。

原生返回、证据分类、owned_resources_closed 与 subscription_cleanup 分开展示。recorded 仅表示有限本地缓存比较记录，coverage 恒 not_proven，通道恒 unpaired，authorizes_paste 恒 false。A→B→A 或 RuntimeId 复用不会恢复原 NativeSession/WinEvent 撤权。ClosedConfirmed 要求正常注销和本地退出/Job 归零；AbortedReaped 不确认注销；RetainedBlocked 不确认本地回收。订阅可能影响 provider 工作量，不能声称环境不受干扰。

本切片只允许离线 FakeCache、合成子进程/Job/管道、jsdom 与编译验证。产品 EXE、真实 UIA 订阅/三字段全局缓存、真实热键/焦点/剪贴板/输入、真实授权及 READY 和个人数据均未获本轮启动授权。离线结果不证明实际 provider 行为、逻辑控件同一性或 P1 自动回贴通过。

2026-11-13 计时修正：focus permission schema=3 明确要求 timing.prepare_seconds=1800、timing.active_seconds=270。启动后的准备窗口最多30分钟；首次成功预留 Arm 时，单独启动不可重置的270秒单调操作截止。grant 总有效期最多2070秒，所有阶段同时受原始墙钟到期和加载时单调上限限制。READY、状态查询、重复 Arm 和墙钟回退均不能续期。普通 session-check-v1 仍只接受最多270秒的旧授权；原返回/清理3秒和证据准备1秒不变。旧 focus schema=2 与新 schema=3 不混用，各候选和每轮授权仍由具体哈希绑定。此修正不续期已结束轮次，也不自动启动新的原生试验。

恢复检查细分诊断保留原 session_check_return_diagnostic schema1 四字段不变。仅在五处外层有效性检查失败时，追加一行 session_check_return_validity schema1，字段为 schema、kind、stage、first_failed_check；分类只取 cancel_requested、deadline_elapsed、target_invalid。它来自原判断的一次短路求值，优先级仍为取消标志、单调截止、原缓存目标有效性，不在失败后重新探测。分类只表示首先失败的检查，不表示其他检查也被执行或只有一个原因；cancel_requested 也不等同于用户主动取消。每行最多256字节，两行共用一次stderr锁定写入，失败不改返回结果；不输出身份或正文。成功或原生函数自身拒绝时不虚构此分类。该日志不能追溯补齐旧轮次缺失的分量。


### Focus evidence offline corrections (2026-11-12)

The child revalidates candidate-bound v2 permission and readiness before the native adapter. READY must now bind parent_pid, parent_created and nonce from the private CONSUMED/PAGE receipt, along with generation and the existing owner/round/scope/candidate fields. Start carries the permission byte digest; the child checks the exact document, OS parent instance, matching executable and membership of the specific nonce-named Job. Old unbound READY is rejected. This retains the existing user-controlled file-grant trust model; private identity details remain in private receipts and the parent-child input pipe.

Evidence lifetime retains the original process handle and checks process creation time, window PID/TID and root topology independently of foreground and sticky policy. Waiting, return and both sides of close check lifetime. Native refusal remains independent. Polling cannot prove logical-control continuity or exclude same-process HWND destruction/reuse between checks; coverage stays not_proven.

Seal and callback sequence admission share the gate. Summarization reconciles admitted sequence with queued records, so an unfinished admitted callback makes quality unknown. Late reads cannot enqueue or mutate the sealed snapshot. FakeCache barriers cover a first equal event and a blocked different/unavailable second event. These are offline boundary-fixture and compile checks; product/UIA/provider execution remains separately unauthorized.

### Monitor authority (2026-11-13, offline corrective contract)

The current candidate requires grant schema4 with monitor `{producer_pid, producer_created, max_age_ms:3000}` and READY schema3. The previous schema3 timing grant and READY schema2 remain historical formats and are refused by this private path. Ordinary Host and session-check-v1 retain their contracts. Start/Ready/Stop/Final child pipe versions and original native eligibility/watch rules are unchanged. Candidate hashes bind each version; nothing upgrades or revives an old round.

`tools/focus-evidence-monitor.psm1` is an import-safe producer/READY module; `tools/focus-evidence-ready.ps1` is the maintained operator entry. Importing does not launch or inspect a product. Its monitor function accepts an already authorized primary process and keeps its handle through exit, including failure handling; it never restarts or terminates that process. Callers must supply the separately authorized launch and explicit final scoped inventory. No current owner/candidate grant or native launcher is generated by this offline stage.

CONSUMED/PAGE/CLOSED receipts use schema3 and bind owner, round, scope, candidate, parent PID/creation, generation, nonce and producer PID/creation. CONSUMED establishes the fresh product epoch; the writer requires its matching PAGE and denies an existing CLOSED. A consumed epoch cannot start another product; READY itself is CreateNew. Product Permission creates a nonce-named manual-reset stop event before CONSUMED and retains the exact producer and parent process handles. The monitor opens that event from the bound receipt; the evidence child independently opens the same event and producer/parent instances before native registration. PID lookup alone cannot approve a reused process. No participant resets the stop event.

The atomic `FOCUS-EVIDENCE-MONITOR.json` snapshot is at most8192 bytes with strict schema1 fields, exact instance bindings, positive sequence, update time, expiry, status and fixed error fields. Starting cannot authorize READY. Healthy requires an update no older than3000ms and no future timestamp or error. Failed is sticky, even if later asked to publish healthy; closed cannot restart. A later sequence may advance but cannot clear the failure. Same-sequence changed bytes or lower sequences are refused by the product; READY binds a minimum sequence. Malformed/missing/stale/mismatched snapshots deny admission, and admitted consumer failure latches the kernel event. Producer error records contain a fixed stage/category and exception type, never exception Message, command lines, target identity or content. Atomic replacement prevents partial JSON from being accepted.

The dedicated child retains its authorized monitor Arc in one process-lifetime OnceLock before native registration. Returning from Permission authorization does not drop that owner. A second authorization cannot replace or reset it; the original epoch is stopped. Child process teardown closes its retained event and process handles. That local handle release remains independent of whether native unsubscribe was confirmed.

The writer checks grant/PAGE/CONSUMED, live exact process instances, event state and two bounded snapshots before CreateNew READY. Product parent and child repeat monitor admission, so an ad hoc READY or an old helper cannot bypass it. Queue and worker checks precede new Arm/capture/return actions and run outside controller/state/clipboard locks. Cancellation adds an optional private request source: after the original explicit cancel flag, only cached state and nonblocking kernel waits run, then the original clock and target checks. The no-source order and probe counts remain unchanged; cancel_requested still denotes a request, not user intent. Fatal stop or producer death invalidates evidence independently of normal subscription cleanup and local reap, including a failure noticed around close or when a completed snapshot is later read.

There is no descendant CIM sampling during interaction. The held primary handle and existing product child Job own their lifetimes. Final inventory keeps query_failed and metadata_unknown distinct from confirmed_count=0; null CommandLine/CreationDate is never turned into healthy zero. An omitted/failed final inventory cannot produce a passing monitor result. A final nonzero primary exit, missing/mismatched CLOSED or unconfirmed inventory preserves failure. These checks do not prove absence of every short-lived descendant or shared provider resource.

A live stalled monitor is denied at the next admission/control-point freshness check. An already running guard reads kernel stop/death, without synchronous file/CIM IO or extra target probes; freshness is not continuously polled inside target guards. Stop checks do not make native operations atomic or promise instantaneous interruption. The existing independent one-shot270s active cap, preparation1800s, grant2070s, evidence startup1s and shared return/cleanup3s bounds remain unchanged. There is no retry, replacement, extension of old grants, or native/P1 acceptance from these offline checks.

Evidence finalization checks monitor health both before and after child close, and subsequent status reads repeat that check outside controller/state/clipboard locks. It validates the unchanged grant and the bounded, instance-bound, fresh, non-replayed healthy snapshot. This evidence-health check accepts the product's own CLOSED receipt; action READY validation still refuses CLOSED. The initial waiting_ready status uses only the kernel/deadline check so that observing an unprepared round cannot prematurely consume its starting monitor. Stale or invalid final evidence latches stop and stays unknown after a later healthy heartbeat. Normal unsubscribe and local reap facts remain independent and continue to completion.

The frontend accepts a closed or retained_blocked wrapper changing only evidence result/quality to unknown/unknown. Generation, revision, phase, every native-return field, capability, evidence flags/authority/coverage/pairing and cleanup facts must match the accepted terminal wrapper. A later otherwise identical recorded/complete_local wrapper at that same revision returns the already accepted Unknown view; it cannot revive validity or hide confirmed cleanup. Other terminal changes still permanently close the boundary. Strict parsing, cross-generation denial and older-revision handling precede this rule; no action or retry is created.

A publisher owns a temporary file only after its exact CreateNew succeeds. Failed replacement removes only that attempt's exact filename after rechecking its absolute same-directory boundary and reparse ancestry; it never sweeps historical temporary files. Any publication IO failure permanently blocks further publication attempts/allocation for this state, including requests for healthy. If cleanup also fails, the one owned file is retained, the exposed failure is the fixed monitor_temp_cleanup_failed classification, and further allocation stops. The in-memory error and stop event remain fatal even when no failed snapshot can be persisted. The monitor leaves its publication loop and keeps the primary handle until that process exits on its own, then disposes its owned handles. An unpersistable failure returns monitor_failed with unconfirmed final inventory, never healthy/success; this path has no final publication retry or automatic restart.

### Same-evaluation cached WatchReason (2026-11-14, offline diagnostic contract)

The outer return check may additionally emit one schema1 `session_check_return_watch_reason` record with exactly `schema`, `kind`, `stage`, `reason`. It carries the reason from the same cached target evaluation that failed that outer check, at the existing stage. Finite values are `watch_missing`, `watch_not_ready`, `watch_invalid`, `watch_stopped`, `policy_invalid`, and `diagnostic_unavailable` for an unsupported native code (including an inconsistent matched code). The existing four-field `session_check_return_diagnostic` and `session_check_return_validity` records retain their fields, bytes and meanings. These three records are at most256 bytes each and512 bytes together, covered over all finite stage/outcome/reason variants. They remain an exact prefix when the optional cached-event record below is appended; all records share one stderr lock/write.

The additive `pf_watch_current_reason(void*, DWORD*)` returns bool and reason from one call to the unchanged `watch_current_state`. The original bool `pf_watch_current` C ABI remains intact. Rust validates native reason codes at the adapter boundary and keeps the bool unchanged. A local result carries the reason through Cancellation and the outer return report; there is no later resampling, posted validation request, shared last-error slot, clock/monitor/target probe during serialization, or NativeSession diagnostic cache. The default richer TargetValidity method invokes existing bool `valid()` once and supplies no watch reason. Ordinary validity guards continue using the original bool path and short-circuit order.

There is no added line for cancel flag, monitor request, deadline failure, bool-only target, success, or a refusal confined to a native internal check. Absence does not establish that native checks passed. Existing return outcomes, all five outer checks, lifecycle, target policy, writer/send gates, grants/READY, schemas and timers remain unchanged. The C++ tests use only stack Watch state and the actual cached evaluator; they do not start watches or inspect the desktop. Offline tests/builds produce a new ordinary unlaunched candidate, with no native/P1 acceptance claim. Historical round3 still has process_checks_passed=false; the old target_invalid record neither identifies its WatchReason nor proves a monitor cause.

### Cached first-invalidating-event snapshot

After an outer `target_invalid` check reports the same-evaluation reason `policy_invalid`, the return reporter may append one schema1 `session_check_return_watch_snapshot` record. Its nine fields are `schema`, `kind`, `stage`, `event`, `relation`, `object`, `child`, `previous_policy`, and `next_policy`. Event, relation, object and child are finite classifications; the last two values are bounded policy bits. No raw window, PID, RuntimeId, title or text is included. The record is at most384 bytes, and the full return report at most896 bytes including newlines.

This record reads the existing first-invalidating-event cache through `pf_watch_diagnostic` once, after the return decision. It is a later cached snapshot, not an atomic view of the failed validity evaluation or proof of focus continuity. Production policy invalidation is sticky; the first event is never replaced. If the event has not yet been published, is missing, or contains unsupported or inconsistent fields, the extra record is absent and the original refusal diagnostics remain. Serialization never queries a clock, revalidates a target, posts a request, drains a queue, waits, or invokes UIA. All original boolean checks, outcomes, resource ownership, cleanup, timers and permission boundaries remain unchanged. The native snapshot test fixture is stack-only and excluded from ordinary builds.

### Return-button focus lifetime

The read-only return button prevents the default focus transfer on primary mouse-down. While its request is pending, it uses `aria-disabled` and the disabled appearance while retaining native button focus and keyboard activation semantics. A synchronous, per-session ref consumes the attempt before invoking the return callback; synthetic clicks are rejected without consuming it. Rejection does not reset the attempt, and a new keyed session owns a new latch. The handler does not call focus or blur. Native target validity, return-stage policy and all permission gates remain unchanged.

Run `node tools/manual-panel-return-focus.tests.mjs <fresh-absolute-output-directory> <installed-playwright-module-path>` for the separate headless browser regression. It drives the actual component with synthetic, non-writing adapters and trusted mouse/Enter/Space gestures, checking focus retention, duplicate refusal, failure handling and session replacement. Outputs stay outside the repository; the browser uses an isolated context with `headless: true`. Browser DOM focus evidence does not identify which WinEvent caused a historical refusal, prove absence of delayed native events or establish P1 acceptance.

### Local UIA callback trace

The private child entry is `--focus-evidence-child-v2`; Start/Ready/Stop/Final all require schema2. Final includes a schema1 trace of at most64 classified rows, ordered by callback admission sequence. Decimal u64 strings preserve sequence/count precision. Target rows contain only runtime relation and ControlType classification; product/other rows contain `not_read`, and missing cached properties remain `unavailable`. The cache still prepares only ProcessId/RuntimeId/ControlType globally before local PID filtering. Local arm runs before publishing the handler to UIA and refuses an already invalid admission state; it never reopens it. Callbacks during subscription and initial cached binding enter the same ordered queue, including A-to-B-to-A changes. After initial binding, READY uses a read-only atomic admission check without taking the callback gate. READY does not establish that in-flight readers have finished: seal and final sequence accounting still downgrade missing rows to unknown.

The versioned native stop ABI retains a fixed64-row snapshot. Seal excludes late appends; incomplete, missing, overflowing, out-of-order or in-flight work cannot become complete_local. Final decoding replays rows and rejects contradictory legacy evidence. Start/Ready/Stop limits remain1536/256/256 bytes; Final is at most16384 bytes including its newline, and the stdout buffer is at most16640 bytes with cap-plus-one detection. Legacy child versions, unexpected stderr and trailing output remain fatal to this evidence channel.

After validated child exit and local cleanup, the parent may write `FOCUS-EVIDENCE-CALLBACK-TRACE.json` with CreateNew and a32768-byte cap, bound to the existing owner/round/scope/candidate/generation/nonce and parent/monitor instances. This optional file records local callback facts even if a separate native or monitor guard refused the round. Missing or failed writes do not change the primary outcome or confirm unsubscribe. Existing grants, receipts, product result, frontend and monitor assessment schemas are unchanged; the file is not an observation-success or P1 input. The trace always remains coverage=not_proven, pairing=unpaired, authorizes_paste=false. It does not prove WinEvent pairing, logical control identity, platform focus continuity, or resolve the round7 refusal.

### Evidence startup failure diagnostics

A failed evidence preparation emits at most one schema1 `focus_evidence_startup_failure` line after its first cleanup attempt. Its seven fields are `schema`, `kind`, `stage`, `reason`, `child_exit`, `cleanup`, and `closed`; the newline-inclusive bound is256 bytes. Stage/reason are finite categories for Start validation, Job assignment, Start writing and READY reading/validation. Unknown errors are normalized, and raw child stderr, paths, identities, HRESULTs and text are never copied into the report. The cleanup fields are a snapshot at emission; later CLOSED receipts remain authoritative if a retained owner is subsequently reaped.

The private child reports typed failures by exit status:40 Start frame,41 invalid Start,42 required Job,43 permission;64 invalid native arguments,65 COM initialization,66 UIA creation,67 cache setup,68 subscription,69 initial read,70 initial binding,71 invalid arm,72 unknown native failure;80 READY write,81 Stop rejection,82 invalid trace,83 Final write. A null `child_exit` means an unknown or unobserved pre-abort exit status. Exit categories report only the child's local failure classification and never prove provider cause, coverage, unsubscribe or authority. Legacy exit2 stays unknown. Every such preparation remains failed; stderr remains fatal and is not forwarded.

The versioned `pf_focus_start_v2` ABI adds one u32 status output:0 success,1–8 the native categories above,9 unknown. Rust and C++ change together within the same candidate. The cache contains the same three properties, and UIA subscription still precedes the initial cached query. Local recording starts before subscription; initial binding is followed by the read-only admission check. Sticky invalidation, seal, stdout schema2, UI contracts and grant/receipt/result versions retain their existing rules. After READY EOF, the parent may wait for a natural exit only within its existing graceful deadline; it then uses the original absolute cleanup deadline and100ms reserve. It never interprets an exit code first observed after its own forced reap as a child report, retries or extends the operation budget.

With `test-fixtures`, build.rs also builds `focus_evidence/eof_fixture.cpp` into the existing OUT_DIR and supplies its path only to tests. This synthetic process closes its own stdout and remains alive, exercising EOF and bounded forced reap without UIA, windows or input. The fixture is absent from ordinary builds. Offline diagnostics do not recover the missing round8 failure reason, fix the panel, or authorize another native round.
