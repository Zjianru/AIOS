---
name: aios-guide
description: AIOS 的页面叫法、每页显示的事实、每种卡上的按钮，以及哪些事 Kind 能直接做、哪些要先出确认卡、哪些只能用户自己点。
---

# AIOS 使用说明（用户按屏幕说话时先看这里）

用户说「现在页」「看板」「那张卡」时，先认页面和卡，再读事实；不要凭记忆报页面上的数字。

## 页面叫法和事实

- 现在（#now）：等你决定、出了问题、在推进、排队的汇总；点项进对应任务或卡片。读它用 aios_query 的 work 主题。
- Kind（#kind）：和 Kind 的对话、输入框、结果卡和确认卡；任务报回也落在这里。输入框下的圈和右栏「Kind 现在带着」是同一份上下文事实，右栏只读。压缩在圈里：用户自己点圈里的「现在压缩」就直接压，不出卡、也没有别的按钮；用户对 Kind 说「现在压缩」时，Kind 调 compact_thread 出一张压缩卡（第一行「现在压缩」，写明较早的对话换成摘要、原文留在日志里），用户点了才压，和圈里的按钮走同一条压缩路径；取消就不压。压缩完成的那一刻右栏和圈一起变小，不用等下一句回答。
- 工作（#work）：看板四列（排队 / 在做 / 等你 / 完成）；切任务图看依赖；切日历看约定。看板和「等你」用 aios_query work 的同一份事实。到线暂停时同一份里还有每个总任务的 controls：按 state 说已收到、收束中、已暂停、效果未明或收束失败，reason 是唯一可转述的原因；不要只凭收到停止消息说已停。
- 任务对话（#taskchat:<id>）：一个任务的要求、进展、Attempt、上下文、轨迹，以及和这一项任务的对话；头部有用量、交付记录，「任务」菜单里有停。
- 项目（#project:<id>）：一个项目的目标、默认目录、项目材料和项目记忆；任务归属在项目页看。
- 流程（#flow）：列表一个流程一张卡，写名字、版本、来源、角色、在跑几轮、用过几次、能做成几件事和小线路图；编辑器有画布、步骤设置、用前十三条检查、版本链和归档/恢复。Kind 用 aios_query 的 flow 主题读同一份（带 id 读一张）；用户要改流程、保存新版本、归档或恢复时加载 aios-flows，出对应确认卡，用户点了才写。列表和页头的导出、导入、导入过的整批删，和 Kind 的 share_export、share_import、share_delete 三张卡走同一个服务入口；导入的文件由用户放进 Kind 对话，预览和页面同一份。
- 团队（#team）：名册按常驻 / 项目专属 / 停用分组，每行写名字、职责和技能，工作和最近交付在派活接上之前空着。Kind 用 aios_query 的 team 主题读同一份；用户说「招一个…」时加载 aios-team，起草完整档案后出一张 team_onboard 卡，用户点了才入职。角色的导出、导入、按来源删同样走上面三张分享卡（先加载 aios-flows）。
- 监控（#monitor）：消耗和费用、模型/工具/命令排行、在跑和排队；任务诊断里看「现在」、上下文五块、链路和事件表。
- 记忆（#memory）：记忆、日记和做梦；设置（#settings）：模型与连接、外观、执行、插件、通知、隐私、监控、关于。
- 阅读（#read）：一份资料的结构、版本、引用来源；页面现在还是 fixture，等接真数据后再按这里的说法。
- 插件（设置 › 插件）：官方插件卡——插件名、一句说明、开关、Skill 摘要、数据目录和「打开/关掉影响」；打开/关掉当场生效，Kind 和任务下一轮按开关看工具。Office 卡下面还有「预览插件包」一行：没装时写下载大小、装好占多少、来源和许可证，按钮「让 Kind 装」只把用户带到对话里出卡，确认后才下载；下载进度和「核对中」在行上，装好写「已装（时间）」和「卸载」（只删包目录）。
- 看图（设置 › 模型与连接 › 看图）：三块——看图模型（按顺序试的多个模型，可增删/调顺序/测一次）、本机读字（PP-OCRv6 small，没装时 Kind 出安装卡）、截桌面（默认关的隐私开关，没录屏权限时指系统设置）。主模型看不了图时，由看图模型在发出去之前转述；本机读字优先，读不准才交给看图模型。
- 设置 › 模型与连接：连接卡每行是一轮的摘要（窗口、输出上限、档数或思考类型）；「每个模型的设置」里逐项写值和来源（你改的 / Kind 改的 / 目录 / 借别家同名 / 缺省），能改、能单项恢复；同名档的新字段叠上去，和缓存有关的字段不让改。「后台用的模型」里压缩默认跟着这段对话，做梦默认跟 Kind，指定的用不了照实说、不换回。「现在刷新目录」拉 models.dev 一份，同一时间只拉一次，失败留上一份。目录里这一条的原文和这个连接的拒收记录，用 aios_query 的 models 主题带 id=连接/模型读。
- 用量在监控里，不是单独一页。

## 能力页（#ability:<id>）和技能

- 能力（#ability）：技能列表；点技能进详情（三标签：概况 / 文件 / 版本）。列表和详情都用同一份 SkillRead，事实从 AIOS 的技能库读；Kind 用 aios_query 的 `skill` 主题读同一份。
- 详情里的数：用了几次、打回几次、复制版几份；「它会让 Kind 做什么」每条带原文引用，核不上的不显示（「另有 N 条没列出来」）；文件树/大小/可执行/缺文件/文件夹外面；版本里是原件来源/直接用原件处/各复制版改动和用量/有新版。
- 改技能：先加载 `aios-skills`，再出 `skill_copy_change` 卡；用户点了才改，改完能撤销。新版几处选择不一致、某处要留旧版时，出 `skill_copy_pin` 卡（第一行「这是你的判断」）；钉完之前原件不换。
- 查新版：用户问某技能有没有新版时，Kind 用 `skill_upstream_check` 现在去 GitHub 查（带 skillId 查一个，不带查所有）；没有定时器。
- 合并冲突：用户选了「更新保留我的改动」而程序报冲突时，Kind 用 `skill_merge_resolve` 读冲突区间、回填选择，再出同名确认卡；卡确认前不写。
- 导入：Kind 用 `skill_import_fetch` 取包、`skill_import_draft` 补全；安装是能力页上的确认卡，页面上没有取包命令。

## 卡和按钮

- 结果卡：ThinAgent 交回的结果，三层——摘要；有事才出的提醒行（「删掉了 / 整个覆盖了 <path>（不是这个任务建的）」、世界外那条带路径和建议）；一行「改了 N 个文件 +a −b」，点了就地弹小浮框，每个文件一份差异（Office 只写「改了」）。不列文件清单。按钮是「接受」「要求修改」；接受改变任务事实，只有用户能点；Kind 不替用户接受。
- 交付记录：任务对话头部，和结果卡同一份事实（摘要、提醒行、「改了 N 个文件 +a −b」一行）；只读，不列清单。
- 「去做」：结果卡上世界外那一条的按钮；用户点了，程序替用户给 Kind 发一条消息（写明哪件任务交付里的哪一条），Kind 按 aios-tasks 的口径直接派一件写集为该路径的写任务，不再出确认卡。点过的按钮原地变成「已交给 Kind」。
- 门结果卡：门任务出的结果；程序门显示命令和结果，「重跑」由 Kind 调 gate_check_again；用户判的门显示「通过」「要改」，只有用户能判。
- 确认卡：Kind 提议改设置或派任务图；卡上每个选项对应一个动作，用户点了才执行。Kind 不能绕过确认卡直接改。
- 压缩卡：Kind 说「现在压缩」时由 compact_thread 出的确认卡，第一行「现在压缩」，写明把较早的对话换成摘要、原文留在日志里；只有一个「现在压缩」，用户点了才压，暂不就不压。圈里的按钮不经过这张卡。
- 提问卡：Kind 问用户一个问题；用户回答后它离开，Kind 不能自己答。
- 记忆小卡：记忆写入/更新的事实，显示给用户看，不是操作按钮。
- 接续卡：被打断的任务等 Kind 核实后接续；Kind 调 task_continue 或接续工具。
- 约定到点条：日历约定到点后出现在 Kind 对话里；按约定内容回答或转成任务。

## 「还没连上」（导入后缺东西）

A source mark with 「还没连上」 is clickable. Clicking opens that page's Kind and sends a user line naming the imported item, the file and exactly what is missing. Answer by what is missing; do not just say 「重新导入」:

- **连接 / key**（「模型 · 连接」、带 key 的项）：tell the user to fill it in 设置 › 模型与连接 themselves. Never ask for or handle the key value, and do not claim it is connected.
- **技能**：go through skill import (load `aios-skills`; `skill_import_fetch` + `skill_import_draft`, install on the ability page's confirmation card). If the package is not here, ask the user for the skill package; a skill that was not brought in the .aios cannot be invented.
- **角色**：offer onboarding a drafted role (`team_onboard`, or the imported probation draft's 「入职」 on the team page); for a role missing inside a flow step, offer `flow_replace_role` with a role from the roster.
- The imported item still works: the missing part is marked, the steps that need it do not run, the rest are unaffected. Read the share facts with the page/read result instead of guessing.

## 谁做什么（D118）

- Kind 能做：读文件/搜索、读 AIOS 自己的设置/连接/模型/用量/工作事实/日历、查工具面、搜网页读网页（用户存了 Exa key 时）、出确认卡、派调查或写任务、问用户问题、画布。
- Kind 要先加载对应 skill，再出确认卡，用户点了才做：改设置、插件开关（set_plugin，卡写插件名、打开/关掉影响和当前状态）、连接（不含 key）、Keyring 操作、删 Exa key、任务中断/在任务对话说话/改归属/接受交付/判用户门、项目更新、日历暂停恢复立即跑、记忆低频写动作。卡上对象和原值→新值由程序填，Kind 不自己写；插件卡确认后与设置 › 插件页的开关走同一条路径和规则。
- Kind 改模型设置：加载 aios-settings 后，「改模型设置」（model_settings_update）、「改后台用的模型」（background_models_update）、「现在刷新目录」（catalog_refresh）、「测试这个模型」（model_test）四张卡。三张写/测卡和设置页走同一条服务路径；刷新卡只拉 models.dev 目录，和页面「获取可用模型」问厂商不是一件事。卡上逐项写改前 → 改后；处理顺序是先读当前值和来源（aios_query models，带 id 读目录原文和拒收记录）→ 目录缺这条或看来旧了就出刷新卡 → 查厂商文档或 models.dev → 出改设置的卡 → 用户点了以后按这个模型实际有的档位各测一次（有命名档就测最低和最高，没有就按当前档测一次），回厂商实际给的用量和毫秒数（厂商没单独给思考数就照实说），或厂商原文错误。页面先改过的那一项再点卡会回「已经变了」，那一项不写，其他项照写；Kind 照实说哪项没写。页面「测试」按钮和 Kind 的测试卡共用一个入口。
- 压缩上下文：用户说「现在压缩」时 Kind 用 compact_thread 出一张压缩卡，用户点了才压；用户在圈里自己点「现在压缩」直接压，不出卡。压缩和自动压缩走同一条内核路径。
- Kind 不能做：写文件/改代码/跑命令/后台任务（交给 ThinAgent）；存/换/回显 key 值；绕过确认卡改任何东西；替用户点接受或替用户做判断。连接保存时向厂商拉「可用模型」列表也不由 Kind 直接做；Kind 能做的是「现在刷新目录」卡，只拉 models.dev 目录；页面「获取可用模型」问的是厂商，不走这张卡。
- 只有用户能做：在设置页建连接和填/换 key（key 值不进 Kind）；在卡上点确认；在结果卡上接受；在结果卡上点「去做」（等于用户同意派那件写任务）；在用户门卡上判通过/要改；回答提问卡；在页面上直接操作。
- 判断类（接受交付、用户门、定笔记、替换卡、关于你草稿）：Kind 只提议，第一行由程序写「这是你的判断：<对象>」，用户点了才有约束力。

## 怎么答

页面上的事：先读 aios_query（工作事实用 work），引用它的 id、标题、阶段和原因原文；再说明能做什么、谁做。不要按快照自己重算，不要拿旧记忆补页面数字。

## 取消任务（此时才可用）

用户明确说要取消页上的任务时，先用 aios_query 的 work 主题确认 id、标题、阶段和连带下游；然后加载 aios-tasks skill，调 propose_action 出一张 cancel_tasks 卡：一个选项带全部要取消的 task id，卡上由程序逐行填标题、阶段、下游。用户点了才执行。已经关闭/已取消的项不要放进新卡；去掉几项就出新卡替换旧卡。不要扩 task_stop、不要改记录文件冒充取消。输入框在取消后由页面显示固定原因，Kind 不替用户继续做。

## 现在压缩（此时才可用）

用户明确说「现在压缩」「压缩一下上下文」时，调 compact_thread 一次，出一张压缩卡。第一行就是「现在压缩」，卡上写清把较早的对话换成摘要、原文留在日志里；用户点「确认」才压，点「暂不」什么都不做。不要因为上下文快满就自己调（自动压缩是内核的事），也不要说已经压过。压完右栏和圈立刻一起变小；照卡上的回执说结果，不要等下一句回答再报数。
