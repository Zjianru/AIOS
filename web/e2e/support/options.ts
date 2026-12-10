//! e2e 宿主/假模型场景的选项。

export interface FixtureOptions {
 /// first request 回一次工具调用（read hello.txt），拿到工具结果后再回最终文本。
  toolTurn?: boolean;
 /// ：第一步先流一段「工具前说明」再调 read hello.txt，第二步回最终答案。
 /// 回放 pace 150ms，让「工具之后、最终答案之前」的实时阶段能被 e2e 观察到。
  pretextTurn?: boolean;
 /// ：同上，但 pace 400ms、最终答案 8 段，设置页往返后还有实时流可观察。
  pretextSlowTurn?: boolean;
 /// F5：120 行长流式回答，内容超过视口、流式追加中。
  t059LongStream?: boolean;
 /// 预写根会话日志带三张程序记忆卡（许可/整理完/没跑成），验小卡渲染。
  memoryCards?: boolean;
  /** 记忆替换卡/关于你草稿卡：预置记忆库 + 两轮回放（替换/两条都留、保存/不用）。 */
  t073Cards?: boolean;
 /// 假模型脚本带记忆工具与做梦（记住/记一笔/攒够许可/整理/撤销）。
  memoryFlow?: boolean;
 /// 做梦第一次模型请求强制 400（失败卡原因用例）。
  memoryFailDream?: boolean;
 /// turn3 里 Kind 调 memory_dream_now（许可卡在回合中途到，live 渲染用例）。
  memoryLiveCard?: boolean;
 /// 两轮都记同一句原话（撤销后重新记入用例）。
  memoryAgain?: boolean;
  /// 用真实事件回放工具记忆小卡：一次 memory_remember 成功 + 最终回答。
  t062MemoryCard?: boolean;
 /// 路径显示：三步回放（cwd 内写、cwd 外写、最终文本）；夹具里的 __CWD__ / __OUTSIDE__ 起服务前换成真实目录。
  pathsTurn?: boolean;
 /// ：最终回答里带一个代码块（复制按钮用）。
  codeBlock?: boolean;
 /// 修复：经写任务 ThinAgent 产生 write/edit/bash + task_report 一轮（工作过程页的
 /// 卡片用）。 收窄后 Kind 没有写/改/跑命令，过程只能由 ThinAgent 合法产生。
  t013ProcessTask?: boolean;
 /// ：一轮里 glob + 一个不认识的工具（搜索卡与通用输入/输出卡用）。
  toolCards?: boolean;
 /// ：工具做完后被停下的一轮（工作过程页的「已停止」）。
  t013Interrupted?: boolean;
 /// ：画布夹具。interactive 是拖滑块/换标签、内容超过 420px 的那张；cdn 验地址清单和隔离；
 /// loop 验死循环不卡页面。 加 versions：同一画布两版（第 2 版用 edits 改），再一条第三轮回答。
 /// 加 send：画布里一个「按这个存」按钮（aios.send），第 2 轮的回答另备一条。
 /// 加 streaming：参数拆成多段慢慢流（「正在画 · 标题」）；errors：脚本报错/
 /// 未处理 rejection/CSP 违规三个按钮。
 /// 审计修复加 init-error（画布顶层一打开就 throw）和 forged-export（画布自己发 export）。
 /// 每份都是手写的模型回放脚本（第一轮回 canvas 工具调用，第二轮回一句回答）。
  canvas?:
    | 'interactive'
    | 'cdn'
    | 'loop'
    | 'versions'
    | 'send'
    | 'streaming'
    | 'errors'
    | 'init-error'
    | 'forged-export';
 /// 每次模型回放延迟毫秒（ 停止用例要在运行中按停止/Esc）。
  slowMs?: number;
 /// first request 回一次 ask_user_question（两题：一题选项、一题自己写）。
  askTurn?: boolean;
 /// ：提问卡的降级回放（25 字小标题、空 label 选项、2233 字的问题）。
  questionDegrade?: boolean;
 /// ：让 question/asked 分批到达（毫秒/帧）。
  askTurnPaceMs?: number;
 /// 模型失败脚本：前两次 500 后成功 / 一直 500 / 401 凭证错误。
  failure?: 'retry-then-succeed' | 'model' | 'credential' | 'unknown';
 /// 高上下文占用回放，用来触发自动压缩 / 让压缩按钮可用。
 /// 压每轮窗口要写模型设置（support/model-window.ts），不是 --context-window。
  highUsage?: boolean;
 /// serve 启动/重开的初始窗口（只影响 ready/status）；每轮窗口按模型设置解析，
 /// e2e 压窗用 support/model-window.ts。
  contextWindow?: number;
  /// T112.S4：压缩卡/圈按钮回放。card = 第二轮 Kind 调 compact_thread 出卡；
  /// button = 两轮普通回答后点圈里的按钮（没有卡）。
  t112Compress?: 'card' | 'button';
 /// 在页面和服务之间加一层可断开/恢复的 HTTP+WS 代理（断线重连用例）。
  proxy?: boolean;
 /// 启动前把根会话状态文件做成 lost / corrupt（说明页用例）。
  rootFault?: 'lost' | 'corrupt';
 /// 先起一个 holder serve 占住写锁，测试 serve 起来会报 busy（说明页用例）。
  busyRoot?: boolean;
 /// ：不预置 Keyring 连接（首次使用用例）；serve 仍能起。
  emptyKeyring?: boolean;
 /// ：假厂商 /v1/models 回的模型列表（保存连接会拉一次）。默认 DeepSeek 的两条。
  vendorModels?: string[];
 /// ：启动前把 settings.json 写成坏文件；serve 仍要能起（读设置是宽松的）。
  settingsFault?: 'corrupt';
 /// ：serve 进程的 HOME；传 'dataDir' 用数据目录（页面路径缩写用例）。
  home?: 'dataDir' | string;
 /// ：用带 reasoning/缓存读写的用量夹具（turn-usage 用例）。
  usageTurn?: boolean;
 /// ：缓存命中不到 1%（usage 夹具的 cacheRead=1/input=1000）。
  tinyPercent?: boolean;
 /// F1：用量夹具去掉缓存写（只填缓存读价的端到端用）。
  usageReadOnly?: boolean;
 /// 验收补 B2：回答里裸文本绝对路径 + `open <path>` 代码块（页面渲染成 /local-file 链接）。
  localFilePath?: boolean;
 /// ：用真 key 录的夹具（多步工具/思考/缓存读/压缩）。
  realTurn?: boolean;
 /// ：先加载 skill aios-settings，再查 AIOS 的设置和用量，最后一句回答（回放）。
  t014Query?: boolean;
 /// ：两轮各出一张确认卡（三个选项一张、一个选项一张），回放只给模型流。
  t014Confirm?: boolean;
  /// 单轮回放 propose_action rule_update，验证 Kind 规则确认卡。
  t103RuleCard?: boolean;
  /// 团队页：Kind 起草一个角色并出 team_onboard 卡（假模型流）。
  teamOnboard?: boolean;
  /// T110.2：按角色派活（任务卡写谁做、改版后新派活用新版）。
  t1102Dispatch?: boolean;
  /// T110.2：先试岗（草稿派小事 → 跑完出入职/不要了卡）。
  t1102Trial?: boolean;
  /// T110.3：员工档案六页（profile：派一件再试岗重做；revise：Kind 出改档卡）。
  t1103?: 'profile' | 'revise';
  /// T110.4：流程页。seed = 预置一张内容运营（v1）；kind = 假模型出 flow_save 改图卡。
  t1104?: 'seed' | 'kind';
  /// T110.5：能力页最近用到。recents = Kind 派两件、ThinAgent 各加载 demo 后报 ready。
  t1105?: 'recents';
  /// T110.6：用流程。use-flow = 预置项目+一张检查全过的流程，Kind 照图建图、ThinAgent 各报 ready。
  t1106?: 'use-flow';
  /// W49.3：预置一张流程，Kind 照图建两件（收集先报 ready，复核停在 bash 信号上），
  /// 用真实任务页取消顶层图并读回 Flow/Task。
  w493?: boolean;
  /// 单轮回放 propose_action settings_update（看图链），验证 Kind 卡改设置后开着的页面当场变。
  t123SettingsCard?: boolean;
  /// 单轮回放 propose_action set_plugin（Office），验证插件开关读者听 settings/changed。
  t123PluginCard?: boolean;
  /// 单轮回放两张卡：改模型设置（加一档）和测试一个模型；卡事实由服务端出。
  t135ModelCards?: boolean;
  /// 两张模型确认卡：十档逐档列出；长档名的请求字段从数组换成对象，验窄栏排版。
  t135CardTiers?: boolean;
  /// 够长的普通回放：一轮会顺带发日记/压缩请求，脚本不能被后台请求吃空。
  t135HighContext?: boolean;
  /// 测试按钮的厂商 400 原文：多次同样的 400，后台请求先吃掉一份也不影响结果。
  t135TestBad?: boolean;
  /// 测试按钮的假厂商在回包里单列思考数；页面要报「思考 N token」。
  t135TestReasoning?: boolean;
  /// 预置两条做梦记录（成功带用量、失败带厂商原文），验监控/记忆两页的做梦展示；
  /// 'latest-failed' 把最新一次换成失败，验设置页失败行只认最新一次。
  t135DreamSeed?: boolean | 'latest-failed';
  /// 两轮各出一张「改后台用的模型」卡（压缩换模型），验卡事实/确认/冲突。
  t135BackgroundCard?: boolean;
  /// T135.14b F3：一件真任务跑到 bash 步时停住等信号，期间改模型设置；
  /// 放开后同一件任务继续下一轮，验下一轮请求用新值。
  t135TaskTurn?: boolean;
  /// T135.14ah：真任务跑到等信号，放开后攒大上下文、自动压缩，再停几秒；
  /// 验压缩摘要按任务连接入原账、运行中任务卡金额当场变（不看结束摘要）。
  t13514ahTaskCard?: boolean;
  /// T135.14b F4：起服务前把真实 models.dev 截取写成目录缓存（不做网络拉取），
  /// 页面走「获取可用模型」→ 加 M4 → 选择器五档。
  realCatalog?: boolean;
 /// ：一张只有一个选项的屏蔽卡，回放只给模型流。
  t014Mask?: boolean;
 /// ：先加载 skill web，再收尾一句回答（联网搜索的目录/工具表用）。
  t014Web?: boolean;
 /// ：先加载 skill web，再 web_search 一次，最后回答引用来源 URL（联网搜索回放用）。
  t014Search?: boolean;
 /// ：先加载 skill web，再读一个网页、读一个本机地址，最后收尾（读网页回放用）。
  t014Fetch?: boolean;
 /// ：起一个本地假 Exa；serve 用 --exa-base-url 指过去。
  fakeExa?: boolean;
  /// 假 Exa 每个搜索都回 429（验证来源冷却与设置页推送）；与 fakeExa 一起用。
  fakeExaRateLimited?: boolean;
 /// ：把 EXA_API_KEY 放进 serve 的环境变量，用来证明 key 不从环境变量读。
  envExaKey?: string;
 /// ：起服务前先放一条旧格式（v16）的根会话日志，用来验旧日志照读。
  legacySession?: boolean;
 /// ：起服务前先写好根会话日志（翻页夹具）。cc-pages：同一条抄送的
 /// agent/inbox/spliced 落在上一页末尾、领取后的 user/message 落在下一页开头。
  kindHistory?: 'cc-pages';
 /// ：任务结果卡。前几种跑真 Kind + ThinAgent 两个会话（按请求体路由）；
 /// missing / bad-json 用预写好的根会话日志直接验卡与退回文本。
 /// live：同一个任务脚本放慢帧间隔，供「在跑时打开任务对话」的实时用例观察。
  /** T058.5：新隔离真服务测试目录：tasks.sqlite 用 symlink 指向 store/，受控期只重命名目标目录。 */
  taskDbSymlink?: boolean;
  taskResult?:
    | 'ready'
    | 'blocked'
    | 'failed'
    | 'waiting'
    | 'missing'
    | 'bad-json'
    | 'chat'
    | 'live'
 ///.6：任务对话长流式（任务页钉底/滚轮不被拉回的 e2e）。
    | 'long'
 /// ：任务对话输入框/抄送/暂停/Attempt 的夹具。
    | 'say'
    | 'resume'
    | 'handback'
 /// ：两个任务、席位 1，验证叫醒停任务可以多占 1 个。
    | 'seats'
 /// 两个任务在同一轮报回（两张结果卡、刷新同序）。
    | 'two'
 /// 长 429 进用量等待：卡/任务页同一行，拨到 due 后新 Attempt 行消失。
    | 'usageWait'
 /// ThinAgent 先说话再调工具（任务对话的 say 步）。
    | 'pretext';
 /// ：重启接续夹具。main 四个任务（两个被打断、一个 ready、一个待答），
 /// single 一个被打断的任务；重启那一轮的路由由测试拿到真实任务 id 后再生成。
  t029Restart?: 'main' | 'single';
 /// ：serve 的启动参数（模拟 ds 预检单的 run.sh：`--connection`/`--model` 只当初始默认）。
  startupSelection?: { connection: string; model: string; effort?: string };
  /** serve 进程的 TMPDIR 覆盖；本机临时目录不可用时的看图失败回执用例。 */
  serveTmpDir?: string;
 /// ：用 catalog 里不存在的模型 id 起会话，让 route_tool_update 返回 None（测工具表全量固定）。
  routeModel?: string;
 /// ：写任务、接受、bash 开关、工作树、非仓库和改错字的真服务夹具。
 /// worktree 场景会在起服务前把数据目录做成一个 git 仓库；expand 的第二段路由由测试
 /// 拿到真实任务 id 后再生成。
  /** Kind 派写任务，ThinAgent 用 office_create 生成 xlsx。 */
  officeGen?: 'office';
  t030?: 'write' | 'ask' | 'expand' | 'bash' | 'retained' | 'stop' | 'worktree' | 'nonrepo' | 'typo' | 'scope';
  /** 任务头部投影：写任务跑完后还能用结束后的总结再写一笔摘要用量。 */
  t135TaskHeader?: boolean;
  /** T078.2：Kind kind_react + kind_say 分条/表情回放。 */
  t078Say?: boolean;
  /** T078.2：Kind 只回表情、空文本完成。 */
  t078ReactOnly?: boolean;
  /** T079.1：有 reaction、正文只是同一表情（页面不画回答）。 */
  t078ReactEcho?: boolean;
  /** T079.1：有 reaction、正文还有别的字（页面照画回答）。 */
  t078ReactText?: boolean;
  /// 监控 WS 双任务夹具（t029 多 task_accept + 放慢 ThinAgent 回放）。
 /// ：任务图夹具——Kind 先 skill 再 task_graph_propose，再 propose_action 出确认卡；
 /// 卡上的 task_id 用 __GRAPH_ID__ 占位，由回放从请求体里换成真图 id。
  t052Graph?: boolean;
 /// ：同一条任务图流程，但第一项 ThinAgent 报 failed（验证下游不自己跑）。
  t052Fail?: boolean;
 /// ：任务图带只读里程碑门（先查 → 独立核查 → 通过后再写）。
  t053Gate?: boolean;
 /// ：调查任务夹具（Kind 直接 task_accept 无写集）；oldCard 是写任务交两份结果；
 /// update 是写任务交结果后改要求（带结果卡进输入框、第 2/3 版要求）。
  t054?: 'investigation' | 'oldCard' | 'update' | 'updateWindow' | 'updateWindow2' | 'reaccept';
 /// ：工作页读侧夹具。board 是四个 ready 调查任务（等你接受≥4）；
 /// history 是写任务 + 后续多轮文本（较早一轮有结果卡）；confirm 是一张没绑任务的确认卡；
 /// f3 是同一任务两次结果落在不同 Kind 轮（F3 定位敏感性）。
  t055?: 'board' | 'history' | 'confirm' | 'f3';
  /// 任务图夹具：预置三张已确认图（有门等你判 / 两上游汇一下游 / 全部关了）+ 一个单派任务。
  t062TaskGraphs?: boolean;
  /// 两层图夹具（4 个叶子关 1 个 / 再拆一个后 5 个叶子）+ 一个单派在跑任务。
  t105TwoLayer?: 4 | 5;
  /// 能力页夹具：data-dir/skills 下一个真技能（SKILL.md + 脚本 + 缺文件/夹外引用）。
  skillStore?: boolean;
  /// 技能导入：回放 Kind 取本地包 + 补全草稿；能力页出现待确认的导入预览。
  skillImport?: boolean;
  /// 技能页：把 12 个样例包逐个导入装好（回放 Kind 取包/草稿），验详情三标签。
  skillSamples?: boolean;
  /// 技能页：Kind 出一张 skill_copy_change 确认卡，点了才写复制版；验改/撤 UI。
  skillCopyCard?: boolean;
  /// 上游与复制版：改一份复制版后再导入同名新版本，页面四选一（update_keep 合并落盘）。
  skillUpstream?: boolean;
  /// 上游与复制版：Kind 出 skill_copy_pin 卡（第一行「这是你的判断」），点了才钉旧版。
  skillPinCard?: boolean;
  /// 混合选择：个人份替换、项目份这次不更新；先 needs_pin，钉旧版后原件才换。
  skillUpstreamMixed?: boolean;
  /// T132.8：任务对话双 Esc 恢复文件（Kind 派写任务，ThinAgent 删掉 sub 后报 ready）。
  t132Rewind?: boolean;
  /// T132.6：交付里世界外一条 +「去做」（Kind 的下一轮按回放派一件写集为该路径的任务）。
  t132Outside?: boolean;
  /// 对象说明夹具：一个有 Kind 写的说明、一个没有（看板卡/任务对话头部正文槽用例）。
  t118TaskNote?: boolean;
  /// 等你顺序夹具：红线已过的接受项 + 没线的接受项（右栏平铺顺序用例）。
  t118WaitOrder?: boolean;
  /// 等你排序夹具：两个没线的接受项，用例用 task_red_lines 直接给值设线后验排序变化。
  t123WaitLinePush?: boolean;
  /// 项目页右栏夹具：两个项目（一个预置项目范围记忆、一个空），规则由用例现写。
  t111Carries?: boolean;
  /// T064.6：预置 calendar.sqlite 与三条 appointment-wake 的根会话日志，驱动日历页/小条/等你。
  t064Calendar?: boolean;
  /// T110.9：Kind 分享/还没连上/提炼的回放脚本（流程用 t1106 夹具的固定 id）。
  t1109?: 'export' | 'import' | 'missing' | 'distil';
 /// ：账本夹具。Kind 带约束派出调查任务；ThinAgent 记两条叙述（同 topic 换一条）、
 /// 查一次历史，再交 ready 报告。
  t056?: 'ledger';
 /// ：程序门夹具。Kind 提一张带程序门命令的图；ThinAgent 只交被把关任务的结果，
 /// 门由程序跑命令。
  t057?: 'pass' | 'fail' | 'timeout';
  /// T135.14ab：Kind 派一件写明连接/模型（custom/MiniMax-M5）的调查任务；
  /// 同一份路由也回后台做梦的文本。
  t13514ab?: boolean;
  /// T135.14af：Kind 派一件指定 custom/MiniMax-M5 的写任务（rm 删 sub 后报 ready）；
  /// 用来验只删模型行、连接还在时纯恢复照旧，需模型的动作照拒。
  t13514af?: boolean;
}
