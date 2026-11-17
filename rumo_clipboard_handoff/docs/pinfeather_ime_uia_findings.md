# IME 只读 UIA 研究：本机结果与待验边界

更新日期：2026-11-01（UTC+08:00）。研究目标是验证自动回贴前能否可靠判断输入法组词状态。当前结果不解除 W0 的 IME 子关卡或 W3 自动回贴限制，不改变已验收的基础收录和搜索能力。

## 本机结果

研究使用独立归档中的 Windows UIA 诊断器，未接入产品宿主。真实输入均由用户在 Edge 合成输入框中使用微软拼音完成；诊断器只读取焦点、身份、HRESULT、接口/范围对象存在性，不读取正文、候选或范围长度，不注入输入或操作剪贴板。

| 人工准备状态 | 接口与范围查询 | 结果边界 |
| --- | --- | --- |
| 空白输入框 | TextEditPattern 接口存在；两个范围查询成功、对象均为 null | 一次有效 idle 观测 |
| 未提交候选，用户确认原位静置 20 秒且无其他操作 | 两个范围查询成功、对象均非 null | 一次受控组词正样本 |
| 按空格提交，用户确认候选消失、文字进入框内并静置 20 秒 | 两个范围查询成功、对象仍均非 null | 提交后恢复为空的预期未通过 |

另一次组词尝试中用户在结束提示前拖动窗口、候选消失，无法确定与采样的重叠时间；该 raw 保留为有效接口观测，不计受控正样本。

上述成功协议观测均为普通权限，目标 PID/创建时间、父子窗口锚点、前后 Win32 快照、两次 UIA 焦点和对象比较通过，子进程在 5 秒监督内正常退出，实际记录耗时 31–47ms。每轮使用新准备确认、完整 8 秒手动切回窗口及单次执行，无自动重试。

**范围对象存在不能直接等同于当前正在组词。** 用户确认已提交时仍取得非 null 对象，说明仅凭该信号尚不能可靠区分组词与提交后的状态。raw 的 ime_judgement 保留为 none，不把未知或矛盾结果改成未组合。

## 诊断器验证

R2e-fix2 的离线审查通过 84 项回归、13 项独立对照及 16 项焦点归属边界对照；48 个逻辑断言包含在回归的一项内。R2f-fix4 的离线审查通过 95 项回归及 21 项独立对照；51 个逻辑断言包含在回归的一项内。回归与真实桌面观测分别计证据。

R2f 的单次真实焦点诊断取得 ControlType=50004、IsKeyboardFocusable=true，补读前后焦点均为 true，三份 Win32 快照一致；历史焦点 false 的原因未确定。其后快照时间顺序具有源码、编译和一次正常路径运行记录，毫秒同值不提供更细调用顺序分辨率。skip 分支覆盖仍来自源码、共享比较函数和镜像 emitter，不能声称已直接运行诊断器 skip 分支。

研究源码、二进制和旧证据按哈希冻结。旧 fix2 四个 exe 曾被贡献者在 fix3 提前编译覆盖，原物来源受损；fix4 及后续实采确认它们未再次变化，不声称已恢复原物。

## 上游解释路径

固定 Chromium 提交 `2dca33025a6310ce8846070e902f7a48f3a89de4` 中，提交路径把提交范围交给可访问性节点，节点缓存范围，两个查询共用同一个缓存读取函数。该路径提示提交后的缓存残留可能影响范围存在性；两个查询的一致结果不是两个独立来源。[提交通知](https://github.com/chromium/chromium/blob/2dca33025a6310ce8846070e902f7a48f3a89de4/ui/base/ime/win/tsf_text_store.cc#L1659)、[节点缓存](https://github.com/chromium/chromium/blob/2dca33025a6310ce8846070e902f7a48f3a89de4/ui/accessibility/platform/ax_platform_node_win.cc#L810)、[共同读取路径](https://github.com/chromium/chromium/blob/2dca33025a6310ce8846070e902f7a48f3a89de4/ui/accessibility/platform/ax_platform_node_textprovider_win.cc#L300)。

这是上游实现证据，尚未证明本机根因：该提交 chrome/VERSION 为 158.0.8113.0，本轮磁盘 Edge 文件版本为 156.0.4314.42，未建立已加载二进制与该提交的对应。需要继续区分缓存、通知时序及具体 provider 版本；不得据此宣称 Edge 缺陷已定位或已修复。

## 当前决定与后续

基础收录、搜索及其既有验收不变。自动回贴继续遵守 IME 未知时不执行的现有规则；快捷面板/热键等任务是否先行，按已确认任务依赖与用户授权执行，不把本次研究描述为整个项目停止。

下一步先只读核对本机版本对应实现与提交清理路径，再设计有区分力的实验。取消、焦点/目标切换、冷启动、失效路径及 VS Code/Terminal 的该 UIA 路线尚未验证；不继续盲目重复同一采样，也不把一条正样本当作全部目标可用。

## 本地证据索引

原始研究资料位于杂项工作区 archive，未作为产品源码或发行包提交：

- `pinfeather-r2f-fix4-review/run-20261025-230937-7255e562/`：离线审查、冻结清单及焦点实采。
- `pinfeather-r2e-idle-acceptance/run-20261025-232533-ca49b5d1/`：四条 R2e 实采、人工观察及对照报告。
- 空白 raw SHA256：`90AD0A3DB7BF650CC7A123808E8FE6F9A47A2D776E4E09E21841D579AD6397E9`。
- 受控组词 raw SHA256：`2B02049BD71572B7BFFD5933DD8656A9258A9F8C4720F8F69EC1D82703AE3262`。
- 已提交 raw SHA256：`32C105DD876A0178DD0CF144A1F3DC995C8DA1954F92505D8B5D41084DB317FA`。

研究资料中的 PID、窗口句柄和时间仅定位历史样本，不能作为新采样目标；每次都须重新固定身份与取得新准备确认。

## 2026-11-01：schema9 I00 补充结果

新一轮目标身份更新后，v13 单次 I00 取得有效 schema9 协议，但首次 UIA 元素没有键盘焦点，两次元素比较不同，焦点归属未通过。TextEdit 和两个 IME 范围方法均未调用，没有形成新的组词判断；自持进程退出码 0 不代表正常原生资源清理已验收。

离线修复、目标更新、实际观测、摘要及消耗状态见 [schema9 I00 结果记录](pinfeather_ime_i00_schema9_results.md)。该记录不代表诊断代码已集成产品，F2 仍为 partial、首轮基础 4/7、自动回贴关闭。

后续离线对照发现，旧父流程会误收协议合法、首次归属成功但最终状态为 stale 的记录。v14 候选补上最终状态检查，168 项离线测试及封包校验通过；没有新增现场采样，原焦点原因仍未知。具体复现、兼容边界及证据索引见上述记录。

独立焦点补读路线随后完成 [wire10 与 F00 离线验证](pinfeather_focus_wire10_offline_results.md)：原 R2f 的 32 层有效模型超过 4KiB，新编码保留原始字段并拒绝超限、混版和矛盾 skip。独立 F00 单次父流程及默认关闭封包通过 133 项离线方法；首次归属 false 的稳定诊断可留证，仍不产生 I00/IME 许可。离线阶段新探针只构建未运行，没有现场许可或 IME 结论。

该 F00 包随后取得独立单次批准和准备确认，但打开固定历史 PID 41124 时 OpenProcess 返回 87，探针未启动，焦点/UIA 查询为 0。事务已消耗并终结，原批准 gate 保留作证据，不自动重试。下次先更新目标身份，再重封新的焦点范围；详细证据见上述结果记录。

目标身份更新 v3 已完成离线封包及42项方法、25项变异验证，仍待独立批准和准备；本轮没有查询当前目标。该范围只更新进程元数据，成功后也不自动启动焦点诊断，具体包与边界见上述结果记录。

用户后续将“已准备”定义为对已说明的确切范围同时批准并确认准备。metadata v3据此完成一次查询，得到PID38152及新创建时间，未查询焦点/UIA/IME。仅离线重绑的新F00 v2已通过137项方法和实际ZIP检查，7个native/source资产不变；新范围仍待新的“已准备”，没有自动实采。原始身份结果、单条同源确认记录和新包摘要见上述结果记录。

F00 v2随后取得新的单条准备确认并完成一次实际采集：三份Win32快照稳定，两次是同一UIA对象，三次HasKeyboardFocus均为已知false；同first补读为Pane50033、不可键盘聚焦。用户人工确认等待期间空白框有闪烁光标，此观察与raw分开保留，未证明根因。焦点诊断可记录，但首次归属仍未通过，IME/回贴许可不变；本次已终结，不重复同样采样，先做离线区分分析。

## 生产判定与版本边界（2026-11-15）

生产观察将两个范围都不存在保留为既有的暂定 Idle；只要任一范围存在，就返回 Unknown，不能仅凭双非空断言 Composing。Unknown 仍拒绝面板回贴准入与发送。这不扩大允许发送的范围组合，也不证明双空在冷启动、订阅前已组词等情形下具有完整覆盖。

本机安装文件版本为 Edge 157.0.4341.57，仅为磁盘版本元数据，未查询正在运行的 provider。已核对同主版本的 Chromium 157.0.8103.79（提交 6dc9bc3bdaea5c35ed6d41fceab2f7a3a2227c4f）：节点缓存传入的组词范围，两个范围接口读取同一缓存；提交标志为 true 时，TextEdit 事件函数在调用 UIA 前直接返回，因此源码中剩余的 CompositionFinalized 分支不构成有效结束信号。[节点与事件实现](https://chromium.googlesource.com/chromium/src/+/6dc9bc3bdaea5c35ed6d41fceab2f7a3a2227c4f/ui/accessibility/platform/ax_platform_node_win.cc#818)、[范围接口](https://chromium.googlesource.com/chromium/src/+/6dc9bc3bdaea5c35ed6d41fceab2f7a3a2227c4f/ui/accessibility/platform/ax_platform_node_textprovider_win.cc#300)。这是上游实现证据，尚未建立 Edge 已加载二进制与该提交的对应。

微软的 TextEdit provider 契约描述了提交与取消时的完成事件，但注册 API 没有提供先前组词状态的补发或原子初始化保证。不能凭无事件、一次 Finalized、范围双空或普通 TextChanged 新增放行依据；真实提交/取消后回贴仍待可用原生判据与授权验收。[TextEdit 契约](https://learn.microsoft.com/en-us/windows/win32/winauto/textedit-control-pattern)、[事件注册](https://learn.microsoft.com/en-us/windows/win32/api/uiautomationclient/nf-uiautomationclient-iuiautomation3-addtextedittextchangedeventhandler)。
