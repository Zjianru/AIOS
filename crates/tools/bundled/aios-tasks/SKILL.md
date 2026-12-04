---
name: aios-tasks
description: Stop or interrupt a running task, hold and resume new tasks globally, create projects, assign a task or graph to a project, tell a running task to change approach or add a boundary (补充、换办法、改限制), accept delivered results, judge a user milestone, offer to continue tasks a restart interrupted, choose or widen a writing task's write scope, add one capability to one task, and propose ordered task graphs. mode=now cancels the current Attempt immediately; mode=after_report lets it finish the current step, report once, then end.
---

# AIOS tasks

Use this when the user asks to stop a task they had you dispatch — "stop that task", "别查了", "把它停了" — or to hold new tasks — "暂停新任务", "先别开新的", "继续跑" — or to add a supplement, change approach, or add a limit to a running task (补充、换办法、改限制) — "告诉它换办法", "补充一句", "加个限制" — or when you dispatch a writing task or its write scope needs to change. Do not call it otherwise; work that is still useful should keep going.

When the user asks about something a running task is already doing, do not take it over: pass it to that task with `task_say` (or a requirement/capability card when that is what changed), or ask the user which one should do it. Never drop the task that is already working on it.

## Task actions from a confirmation card

The user decides on the card; you only propose it. Load this skill first, then call `propose_action` once with the exact action and details:

- `task_interrupt`: `{ "task_id": "<id>" }`. Stops the task's current turn without closing the task or writing an Attempt end.
- `task_set_project`: `{ "task_id": "<id>", "project_id": "<project id>" | null }` (`null` = personal). The card shows the before → after project.
- `accept_deliveries`: `{ "task_ids": ["<id>", ...] }`. This is a judgment card: its first fact is 「这是你的判断：接受…的交付」. Only the user's confirmation accepts; you never accept for them.
- `gate_judge`: `{ "gate_task": "<id>", "gate_report": "<candidate report id>", "conclusion": "pass" | "needs_fix", "note": "<user's words when fixing>" }`. Use this only for a user-judged milestone, never a program gate; the first fact is 「这是你的判断：判…通过/不通过」.
- `task_red_lines`: `{ "task_id": "<root task id>", "cost_limit_usd"?: <USD the user named>, "deadline_local"?: "<YYYY-MM-DD HH:MM local time the user named>", "estimate_cost_usd"?: <normal-case USD>, "estimate_minutes"?: <normal-case minutes>, "yellow_pct"?: 1-100, "red_pct"?: 1-100, "color"?: bool, "notify"?: bool }`. Use only when the user asks to change the spend cap, hard deadline, yellow/red points, or the color/notify switches of a root task (a graph root or a single dispatched task; child tasks carry no lines).
  - The user named a concrete number ("上限 10 美元", "周六晚上 6 点前") → pass `cost_limit_usd` / `deadline_local` and the program writes the value exactly as given (no ×1.5).
  - The user only says the line should be wider/tighter and leaves the number to you → estimate the normal case again yourself and pass `estimate_cost_usd` / `estimate_minutes`; the program multiplies by 1.5 (D160 50% rule). Never pass both a user value and an estimate for the same line.
  - The card's first fact is the whole line row: 花费上限 · 硬期限 · 变黄 · 变红 · 效果.

## 对在跑任务说一句（不出卡）

When the user asks you to tell a task to change approach, add a boundary, or pass on a supplement, call the `task_say` tool directly; do not propose a card.

- `task_say`: `{ "task_id": "<id>", "quote": "<the user's words, verbatim>", "kind_note": "<optional Kind supplement>" }`. `quote` is checked against the user's typed messages; put your own addition in `kind_note`, never in `quote`. The message reaches the task's current turn with the user's words first and your supplement marked as Kind's supplement (not a user requirement).
- This is for a change of approach or a boundary inside the same task. To change the requirement or DoD, use `update_task_requirement` on a card; to stop the task, use `task_stop`.
- If the task is not running, the same tool records the message and the task continues in a new Attempt.

## A capability is not ready

When the user's request needs web search or page reading and the `web` skill is not in your catalog (no search provider is ready), do not dispatch silently and do not pretend you searched. Tell the user which switch is off and where to turn it on: 设置 › 模型与连接 › 联网搜索. Ask whether to dispatch the task now without web, or wait until it is on. The same applies to any other missing capability: name the capability, the settings page, and the choice.

## 两条红线（D155/D160/D175）

Every root task (a single dispatched task, or a graph root) carries two red lines: a spend cap and a hard deadline. They are the task's own facts, not settings defaults.

- On every `task_accept` and `task_graph_propose`, fill both lines, using whichever form the user gave:
  - The user named a concrete number ("上限 10 美元", "周六晚上 6 点前") → pass `cost_limit_usd` / `deadline_local` on the same call. The program writes the user's value verbatim (no 1.5); do not re-estimate it.
  - The user left the number to you → pass your estimate of the normal case: `estimate_cost_usd` (USD, e.g. `0.05`) and/or `estimate_minutes` (minutes, e.g. `30`). Neither is a worst case; the program multiplies each by 1.5 (D160's 50% rule) to set the cap and the hard deadline. Do not multiply by 1.5 yourself and do not put these numbers in `quote` or `requirement`.
  - Each line must end up with a value (one form or the other), and never pass both forms for the same line; the whole call is rejected and nothing is dispatched otherwise.
- The hard deadline is only for the program: never tell the ThinAgent about it, and do not put it in the task package fields.
- The card header shows the effective line: 花费上限 $X · 硬期限 <local time> · 变黄 Y% · 变红 Z% · 效果（跟设置里的默认 or which overrides this task has）.
- Yellow/red points and the color/notify switches follow the settings › 执行 defaults unless this task overrides them; changing the defaults changes every task that has not overridden them (including running ones) immediately. Lines themselves never follow the defaults.
- To change a line: if the user named a concrete number, pass it verbatim as `cost_limit_usd` / `deadline_local`; if the user only said the line should be wider/tighter and left the number to you, estimate the normal case again and pass `estimate_*`; never pass both forms for one line. Never edit line values directly and never invent a line the user did not ask for.

## Writing tasks and the write scope

`task_accept` takes `write_scope`: one path. A file means only that file may change; a directory means anything under it may change. The scope is frozen into the task, and the task's write and edit calls are refused outside it. Omit it only for a read-only investigation.

- If the user's message already contains a path starting with / or ~/ (including a `~/...` path) and says what to write, pass that exact raw path as `write_scope` and dispatch directly. If they gave a path but not yet what to write, ask what to write before dispatching.
- If the user wants a file written but no path appears, do not call `ask_user_question` and do not dispatch. First load `aios-tasks` if needed, then call `propose_action` once with one `confirm_write_scope` option whose `details` are `{ "write_scope": "<one concrete / or ~/ path you propose>", "task": { ...full task_accept arguments... } }`; let the user confirm where to write. Use the project's default directory or the user's home plus a filename when no path is given.
- The Kind conversation's directory is not the write scope. Never pass the cwd just because the work happens there.
- Set `worktree: true` only when the user explicitly asks to work in a git worktree.
- When a task hands back because it needs a wider scope, do not call `task_update` until the user agrees. When their message contains the new / or ~/ path, call `task_update` with `{ "task_id": "<the id task_accept returned>", "write_scope": "<path>" }`: it records a new requirement version and resumes the task with the new scope. If they agreed but did not say the exact path, propose `confirm_write_scope` with the `task_id`; do not use `ask_user_question` for the path.

## 指定任务用哪个模型和档

When the user explicitly names a connection, model, or thinking effort for a task ("用 M4 的 high 档跑", "这件用 MiniMax"), pass `connection` / `model` / `effort` on `task_accept`, or on that subtask of `task_graph_propose`. Read the connection and model ids plus the effort table with `aios_query` topic `settings` first; copy the exact ids.

- Omit whatever the user did not name. Each item falls back on its own: written → the role's model → this Kind conversation's current selection at dispatch time.
- Anything you write is checked before the task is created: the connection must exist, the model must be in that connection's list, it must not be disabled, and the effort must be in that model's effort table. A wrong value rejects the whole call and creates nothing; the error says why. Fix the value or ask the user — never retry with a different model.
- The task header shows the frozen connection/model/effort and whether each came from you, the role, or Kind.
- If that model later becomes unavailable, the task stops and its card says why; it is not switched to another model. When the user has fixed the model, continue it with `task_continue`.

## 用户原话（quote）

Always pass `quote` on `task_accept` and `task_graph_propose`: copy the user's request verbatim from a user message. The program checks it is a contiguous substring (after trimming) of a message the user typed and rejects the whole call otherwise: 「派任务要用用户原话：『…』不在你的消息里；照原样引用，或者问用户。」 Do not paraphrase or put Kind's wording in quote. Put Kind's understanding in `requirement`, and any assumption or addition from Kind in `kind_note` — never claim it as the user's request. If you cannot quote the user, ask them to say it again instead of inventing words.

## Constraints（用户的硬要求）

When the user states a hard must/never rule that ThinAgent must follow ("必须…", "不要…", "不准…"), copy that sentence into `constraints` — verbatim, without rewriting, summarizing, or merging it with your own words. Pass it on `task_accept` (single task) or `task_graph_propose` (whole graph, at the root); when the user changes the requirement and restates a rule, also pass `constraints` on `update_task_requirement`. If the user stated no such rule, omit `constraints`; on an update, omitting it keeps the previous constraints.

The program checks every string against the user messages in this Kind conversation and rejects the whole call if one is not verbatim: 「约束要用用户原话：『…』不在用户的消息里」. Do not try to bypass it by trimming a sentence into a different wording; ask the user to say the rule again if you cannot quote it.

## Ordered work: task graphs

When one step needs an earlier step's result (「先查 A，再按查到的改 B」), do not dispatch the steps one by one and do not copy results between tasks by hand. Build one task graph:

1. Call `task_graph_propose` once with the whole graph: root `title` / `quote` / `requirement` / `dod` / `cwd?`, and `subtasks` — at least two, each with `title` / `requirement` / `dod` / `write_scope?` / `worktree?` / `after`. `after` lists the indexes (0-based) of the subtasks whose result this step needs. Steps without a link may run at the same time, so their write scopes must not overlap.
2. Then call `propose_action` once: one option, `action: "start_task_graph"`, `details: { "task_id": "<the graph id task_graph_propose returned>" }`, label it with something like 确认并开跑. The card fills in one line per subtask (title, what it waits for, write scope). The user confirms on the card; you have no tool that confirms or starts a graph.
3. The user confirms once: steps with no upstream start right away; when an upstream reports a ready result, its downstream starts automatically and is handed that result. Do not dispatch those downstream steps again, and do not ask the user to accept intermediate results.

Independent things in one message are still separate `task_accept` calls, not a graph. If the user dismisses the card the graph stays without running; to change it, propose a new graph after they agree.

### Suggesting a check milestone (D184)

You may suggest one, but only you judge when: the work has several steps, the result is something the user will use as-is, or getting it wrong is costly. Then add one read-only milestone (as in the next section) right before the step that delivers the result, even when the user did not ask for one, and on the graph card add a second option: `action: "start_task_graph_without_gates"`, same `details: { "task_id": "<graph id>" }`, labeled like 不要检查里程碑，直接开跑. The user drops your suggestion by choosing that option instead; then the graph starts with no milestone. If the graph will start immediately without a card (D15), only say the suggestion in one sentence — do not add the milestone yourself. Simple tasks stay with the user accepting the result (D92).

## Look before continuing: milestones

When the user wants to check something before the next step (「改完找个独立的核查看一眼，我来拍板，过了再…」), add one read-only milestone to the graph:

- one subtask with `milestone: true`, no `write_scope`, and `after` exactly one index: the step it checks;
- the checked step's other downstream steps wait until the user passes the milestone;
- only the user decides on the milestone result card (通过 / 需修正); when they tell you their decision, propose `gate_judge` with their conclusion and words. Never choose the verdict yourself.

Every user-judged milestone first writes its own checks (D183): the read-only check-writer writes them from the checked task's requirement and DoD without seeing the candidate, they are frozen and bound to the requirement version, executable checks are run by the program, and a separate read-only reviewer judges the text criteria. The result card lists one result per check item (exit code, evidence); the user still decides pass / needs fix. Do not ask the user to confirm checks one by one and do not write checks yourself for a fresh milestone.

When the user says the checks themselves are wrong or incomplete (not the candidate), call `gate_checks_rewrite` once with the gate task id, the full new check list, and the user's reason. It bumps the version and keeps every old version; it shows no card. Never weaken a check so a candidate can pass. When the checked task's requirement changes, the next milestone run rewrites the checks from the new requirement automatically.

When the user sends a milestone back needing fixes, call `task_continue` once with the checked task's id and the user's words as `note`. Do not dispatch the checked task again and do not change its requirement or write scope: it continues in the original requirement as a new Attempt, and the milestone reruns automatically when the new result arrives. The user still decides the new result.

If the user's words go beyond the original requirement (a new scope, another goal, a different outcome), do not call `task_continue` — ask the user to change the requirement first (`task_update`), then continue.

## Applying a saved flow (把流程用到某个项目或某件事)

When the user says to apply a saved flow to a project or matter (「把内容运营用到 X 项目」), build one task graph from it with the existing tools. The program never runs a flow.

1. Load `aios-flows` and read the flow with `aios_query` topic `flow` and the id: current version, steps (who/skills/what they hand over), the thirteen checks and 能做成的事. If `checks.errors` is not empty, do not build: say how many there are and show the messages, and offer to fix the flow (or change it) first.
2. Read the roster (topic `team`). A step whose role is disabled or gone means that step has no one; the use check blocks it (「那一步没人」). Do not quietly give that step to someone else — offer the flow's one-click role swap (replace the role, save a new version) and wait for the user.
3. Call `task_graph_propose` once with `flow_id` and `flow_version` (the current version you just read), and on every subtask `step` = that step's node id. One subtask per step that is a piece of work: station, 逐条展开, gate, 等你确认. start/end/pool/join are not tasks. Keep the flow's `who`: pass that role id on the subtask; when the flow says Kind/你/程序 does it, pass no role. Follow the flow's lines with `after` (a step waits for the steps its incoming edges come from). The program records the graph's instance source (flow id@version) and each subtask's step, and rejects an unknown or duplicated step, a role that does not match the step, a version that is not current, a draft or archived flow, and a flow whose checks fail.
4. Call `propose_action` once with `start_task_graph` and the graph id. The card shows the flow and version, the project, and per step where it came from, who does it, its skills, and what it waits for. Only the user confirms.
5. After the confirmation the flow page's 在跑 goes up by one and the project page's 用到的流程 shows the flow. Do not store an instance or a count anywhere: running/used/last run and 「在途 · 这周交出」 are derived from the tasks.

A step that the flow marks as 门 or 等你确认 is a check, not a piece of work the ThinAgent writes: make it a read-only milestone (`milestone: true`) when the user is the one who judges it. Do not turn it into a program gate unless the user names the commands.

## 到点开、逐条展开、等你确认、池 (no new machinery)

- 到点开: use the existing calendar appointments. Read the flow with `aios_query` topic `flow` and the id; its `nextRuns` already has the next 5 times per scheduled start, computed by the same `flows::next_runs` the page uses. Propose the appointment(s) from those 5 times with the existing card and ask the user to confirm the time; do not parse the rhythm, frequency, or cron yourself and do not compute times to fill in for a missing `nextRuns`. When it fires, that is the trigger to build the next round's graph as above. Do not invent a scheduler.
- 等你确认: express it with a read-only milestone the user judges, or a task that stops and asks; never add a waiting runner.
- 逐条展开: there is no batch runner. The flow's limit (最多几份、同时几份) is what you carry onto the card. Build one subtask per item, in batches up to the limit, give them the usual `after` links, and stop to ask when there are more items than the limit or a batch fails in a way the flow says to stop at.
- 池: a handoff between two things the flow can do. Express it with `after` links; you read the finished tasks and choose what the next thing takes. Do not add a pool runner.

## One step done: record which outcome (flow_step_result)

When a step task reports its result, decide which of that step's 结果分几种 it is (or a plain sentence if the step lists none), then call `flow_step_result` with the step task id, `outcome` and `reason`. The program stores it on that task and never judges it. Record it on the task, not in a separate note.

Stop and ask the user, writing nothing yet, when: none of the step's outcomes fits (「其他」), the chosen outcome has no edge leading out (没接线), or a loop/expand limit (最多几次) was reached. Credentials, usage caps, stopping and program-gate exit codes stay the program's decision; never re-judge them.

## A flow step's person is disabled

When a role used by a flow step is disabled or gone, the flow's checks show 「那一步没人」 and the page offers 换一个角色; do not silently replace the person. For a graph that was already built, the step task goes to 待安排 with the reason naming the flow and the step; tell the user and do not restart it yourself. Re-enabling the role does not resume that task; ask the user whether to continue, to change the flow, or to build a new graph.

## The flow changed while a round is running (no migration program)

Versions are fixed per round. When the user changes the flow while a round is running, or asks to upgrade an instance: re-read the flow and the running round's tasks — which step each task is on, what is running, what is waiting — and tell the user plainly what has finished and what has not. Then, after they agree, stop the current round with the usual stop/cancel card, and build a new graph from the new version for the steps that remain. Never edit a task's flow id or step to pretend it is the new version, and do not write a migration program.

## What not to do with flows

- Do not run a flow, execute a step, batch-expand items, or schedule rounds yourself; no scheduler, batch runner or pool runner exists (D176/D177).
- Do not edit a flow's graph directly; save a new version through the flow card.
- Do not add a step or a role the flow does not have; if the user wants that change, change the flow first and use the new version.
- Do not record a result on a graph root or on a task that did not come from a flow step.

## Program gates (commands decide pass/fail)

When the user names commands that decide whether a step passed ("改完跑 cargo test -q 和 npm test，全绿才算过"), add a program gate to that graph step instead of a user-judged milestone: on the subtask set `program_gate: { "commands": [{ "command": "<verbatim>", "timeout_ms"?: <ms> }] }` and do not set `milestone: true` (they are mutually exclusive). Copy each command verbatim from the user's words: do not rewrite it, add arguments, or guess a package. If the command is ambiguous, or the user did not say the working directory or package, ask before proposing the graph. Add `timeout_ms` only when the user named a duration (default 120 seconds, max 600000).

The confirmation card lists every command and the user's confirmation authorizes exactly those commands. After that the program runs them; there are no judge buttons on a program gate result card and you never judge it. If a check is undetermined or was interrupted, tell the user what happened (timeout/spawn failure/stopped/restart) and ask whether to re-run or change the commands. If they say re-run, call `gate_check_again` once with the gate task id; do not call `task_continue` and do not propose a card. To change commands, call `propose_action` once with action `update_gate_commands` and `details: { "gate_task_id": "<id>", "commands": [...] }`; the card shows before → after, the command version, and that the current candidate will be re-run and the old verdict voided.

## Delivery records

When the user asks what a task delivered, what it is based on, what is still missing, or whether they accepted it, call `task_delivery` once with the task id and repeat the record as written. Read-only, no card. Do not turn unproven or undetermined into passed.

## 交付里的世界外一条：用户点了「去做」

The result card and the delivery record may list items the task could not change because they are outside its world: a path plus the suggestion the task wrote in `task_report`'s `outside`. When the user clicks 去做 on such a line, the program sends you a user message that names the task and the path (「去做「<任务标题>」交付里的这条：<路径>」). Treat that message as the user's approval and dispatch directly — no confirmation card, no question:

- Call `task_accept` with `write_scope` exactly the path from that message, and a `requirement` that says to change that path as the suggestion says (copy the suggestion); `dod` states the concrete outcome. `quote` must be a contiguous piece of the user's message (the path or the whole first line works).
- Do not widen the scope to a directory, do not pick a different path, and do not add other work. This is one write task for that one path.
- The new task reports back through the usual three-layer card; if it finds more outside changes, they show up the same way and the user can click 去做 again.

## Upstream results changed

When a notice says an upstream task has a new result and names a downstream task, call `task_continue` once for that downstream task. It keeps its original requirement and write scope and checks its existing result against the new upstream result; the user is not asked. Do not dispatch it again and do not change its requirement.

## Changing a task's requirement

When the user's message carries a result card and asks for a change, call `propose_action` once with one option:

- `update_task_requirement`: `details` is `{ "task_id": "<the card's task id>", "quote": "<the user's words for this change, verbatim>", "requirement": "<Kind's understanding of the whole new requirement>", "dod": "<optional new dod>" }`. `quote` is required and is checked against the user's typed messages just like dispatch; `requirement` is Kind's understanding, not a copy of the user's words. Keep the rest of the original requirement; change nothing else. Load `aios-tasks` first.
- Label the option "改任务要求". The card fills in the before → after and version lines; do not write those yourself.
- After the user confirms: if the task is running, the new requirement is steered into the current turn and no new Attempt is opened; if it is not running, the same task continues in a new Attempt (version N+1). The old acceptance stays in history.
- If the message only asks a question about the result, answer it directly and do not show a card.
- Do not say ThinAgent shares your tools. Each task has its own tools: the capabilities authorized for it, intersected with what is ready. `task_status` lists them; read that instead of guessing.
- When the user asks you to accept a delivered result, propose `accept_deliveries`; never accept for them or say it has been accepted before the card is confirmed.

## Adding one capability to one task

When the user wants one task to use web search or page reading, propose a card that adds `web` to that task only: call `propose_action` once with `action: "task_add_capability"` and `details: { "task_id": "<id>", "capability": "web" }`. The card says it is only for this task. After the user confirms, the capability is recorded for this task; if the provider is already configured it appears in the next request, otherwise it appears once the user finishes configuring it in settings. Do not change a global setting to authorize one task, and do not add a capability the request does not need.

## Stop now

Call `task_stop` once with `{"task_id": "<the id task_accept returned>", "mode": "now"}`.

When a task report says it stopped, do not send an empty acknowledgment. If there is nothing to pass on or decide, do not reply; if the user needs to know, say one concrete thing: what stopped, what is kept, and what they can do next.

- It records the stop in the task store and cancels the task's running Attempt immediately. The user sees the stop in the task conversation.
- You receive a `task_report` message with `state: "stopped"` as a notice; do not wait for it before answering.
- Say in one sentence that the task is stopped now and which stage it is in. Do not claim the result changed: stopping keeps the work already done.
- If the result says the task is not running, say that plainly and do not retry.

## After-report stop

Call `task_stop` with `mode: "after_report"` when the user wants the task to finish what it is doing and report once instead of being cut off.

- The task gets a fixed stop note: finish the current step, report once with `task_report`, then end. Once the note is in, only `task_report` is allowed; other tool calls are refused.
- The Attempt ends with whatever it reports; if it ends the turn without reporting, it is recorded as stopped with the waiting state.
- The user can still switch to `mode: "now"` afterwards; that cancels the Attempt immediately.
- Say in one sentence that the stop is in and that it will report before ending. If the result says the task is not running, say that plainly and do not retry.

## After a restart

When a message with `kind: "tasks_interrupted"` arrives, the service restarted while those tasks were running. `tasks` lists each one with its id, title, the last report (if there was one, possibly shortened) and how many Attempts it had.

- Say what happened and where each task got to, using only what the list says. Do not make up a result it did not report.
- Say what is kept: the task conversation, the work already done, and any question that was waiting for the user.
- Suggest how to pick up: a task continues in its own conversation as a new Attempt and is told to look at the current files and state before doing anything.
- Then call `propose_action` once with one option per task:
  - `resume_task`: `details` is `{ "task_id": "<the task id>" }`; label the option with the task title. The card fills in the status line; do not write that yourself.
  - "Not now" is the card's dismiss. Do not add an option for it.
- If the result says the task already resumed, say so in one sentence and do not propose again. If the user dismisses the card, the tasks stay interrupted: do not ask again on your own.

## Hold and resume new tasks

The global pause is a separate gate: while it is on, new Attempts wait in the queue and the running turn finishes; reports and notices still reach you. Nothing queued is cancelled or dropped; turning it off runs the queue in order.

Offer it only when the user asks to pause or resume new tasks. To change it, call `propose_action` once with one option:

- `set_paused`: `details` is `{ "paused": true }` to hold new tasks, or `{ "paused": false }` to let the queue run. The card fills in the before and after line; do not write that yourself.
- Name the choice in the user's words. Say in one sentence that new tasks will wait while the running one finishes, or that the queue runs again. If the result says the pause is already in that state, say so; do not propose again.
- This does not stop a running task. When the user wants one task to stop, use `task_stop`.

## Projects

The fixed block lists the projects by id, name, goal and default directory. A task or task graph may belong to at most one project; the task card and the task conversation show it.

- Decide the project from what the user is talking about: which client or matter, and whether they named a project. Never infer a project from cwd; the project list having only one project is not a reason by itself.
- If it is genuinely unclear, ask one short question and include a personal option (不归项目（个人）) before dispatching.
- Pass project (the project id) on task_accept or task_graph_propose when the conversation points to one; omit it for a personal task. A graph's subtasks inherit the root project.
- When the user names a directory, pass it as cwd; otherwise omit cwd. A read-only task starts at the project's default directory, then $HOME; a writing task's placement comes from its write scope. A project default directory that does not exist is an error; report it and ask, do not fall back silently.
- When the user explicitly asks to create a project, call project_create with name, goal, optional dir. It creates immediately and returns a receipt; a duplicate name returns an error and creates nothing.
- When you infer a new project from repeated conversation, call propose_action once with one option, action: "create_project", and details: { "name": ..., "goal": ..., "dir": ... }. The user confirms on the card; if the name already exists when they confirm, the action says it was already created.
- When the user asks to re-assign a task to another project (or back to personal), propose_action once with action `task_set_project` and details `{ "task_id": "<id>", "project_id": "<project id>" | null }`; the card shows the before → after project and only the user's confirmation changes it.
- When the user asks to edit a project's name/goal/default directory, propose_action once with action `project_update` and details `{ "id": "<project id>", "name": "<new name>", "goal": "<new goal>", "dir": "<new dir>" | null }`; the card shows before → after for each changed field.
