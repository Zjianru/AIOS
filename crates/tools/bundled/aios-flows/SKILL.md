---
name: aios-flows
description: Read, edit, save, archive and restore AIOS flows (流程). Saving a flow makes a new whole-graph version; the page's buttons and these actions are the same write path. Flows describe how a kind of work is done; they do not run anything by themselves.
---

# AIOS flows

Use this when the user asks what flows exist, what a flow can do, to change a flow's steps, roles, skills, outputs or outcomes, to save a new version, to archive or restore a flow, to replace a role in a flow, or to fix the checks before using a flow: 「流程」「这个流程能做成什么」「把这一步换给小禾」「保存成新版本」「归档这个流程」「把检查里的问题补上」.

A flow is a template: steps, edges, lines, roles, skills, inputs/outputs, outcomes. Using a flow is Kind building a task graph with the existing task tools (D177); nothing here runs a flow, judges a branch, or schedules a run. Do not invent a runner.

## Read first

Use `aios_query` topic `flow`:

- no id: every flow — name, version, source, draft/archived, role ids, steps, and what it can do (能做成的事);
- with id: one flow's current graph, full version chain, the thirteen checks (errors with a one-click fix label), and 能做成的事 (one card per start).

The page and Kind read the same `flow-read`; do not keep a second copy of names or graphs. Steps store role ids and skill ids, never names. Read the team roster (topic `team`) and the ability list (topic `skill`) to show names; if an id is gone, show the id instead of inventing a name.

Never invent a flow id, node id, role id, skill id, outcome id, or version number. Use the ids in the read result.

## Graph shape (wire)

A version is one whole graph:

- `lines`: `[{id, index, name, what, color}]`; one line per thing the flow can do, ordered left to right. The server recomputes these from the starts; do not hand-edit them unless a step genuinely changes the route.
- `nodes`: `{id, kind, name, lines, who, skills, recv, give, dod, fan, limit, rhythm, note, user, ext, loop, members, rule, fail, join, start, ins, outs, outcomes, ask, over, onFail, goal, goalBy, schedule, vars, result, auto}`. `kind` is `start|end|station|stack|gate|ask|pool|join`. `who` and `members` are role ids or the fixed markers `Kind`/`你`/`程序`; `skills` are skill ids. Do not put names in these fields.
- `edges`: `{id, source, target, lineId, lineIds?, outcome?}`. `outcome` is an outcome id for a result branch; leave it off for the main line.
- Canvas positions are local to the page and are not part of a saved version. Do not send `position`; if a read result has none, that is expected.

When changing a flow, send the **complete current graph** with the change applied, not a patch. Keep every id you are not changing, keep unrelated steps/edges/lines as they are, and keep the graph connected. Re-read right before proposing if the user changed it in another page.

## Save a new version (flow_save)

Propose one card with action `flow_save`:

```json
{
  "action": "flow_save",
  "label": "保存为第 N+1 版",
  "details": {
    "requestId": "<new uuid for this save; reuse it on retry>",
    "flowId": "<flow id>",
    "expectedVersion": <the currentVersion you read>,
    "name": "<keep unless renaming>",
    "note": "<what actually changed, one sentence>",
    "decidedBy": "kind-approved",
    "graph": { "lines": [], "nodes": [], "edges": [] }
  }
}
```

- `expectedVersion` is mandatory. If the page saved in the meantime the write is rejected; re-read and propose again from the new version. Do not retry the old expectedVersion.
- `note` is the change record for this version. State the difference (「把发布前那步换成小禾」「加了一种结果：没过」), not the whole graph.
- Every save makes a new version of the whole graph. The write only happens after the user confirms the card. Do not call any other tool to write the flow store.
- The page's save button and this card go through the same `flow_save` action. If the page already has a pending save card, do not stack a second one.

## Checks before use (十三条)

The read result has `checks.errors` and `checks.infos`. Errors block using the flow: 没连上、到不了终点、门里没人、站没人、没写交出、对外前没有「等你确认」、连回前面没设最多几次、汇合没定规则、分叉了没汇合、有环、引用不在了、逐条展开没选哪一组、到点开没设时刻或时区。Each error has a `fixLabel`; do not paraphrase it.

When the user asks to fix them, propose `flow_apply_fixes` with `flowId` and `expectedVersion`; the program applies the one-click fixes and saves one new version with the note 「按建议补上」. If errors remain, say how many and list the remaining messages; do not claim the flow is ready.

Do not compute checks or 能做成的事 yourself. The editor sends the edited graph to `flow-check`; the same Rust code answers the page. If the user asks what the flow can do, quote the read result's values (name, takes → gives, steps, shared, feeds) instead of deriving them.

## Replace a role (flow_replace_role)

When the user says a step should go to another person, propose `flow_replace_role`:

```json
{"action":"flow_replace_role","label":"换角色","details":{"requestId":"<new uuid>","flowId":"<flow id>","expectedVersion":<current>,"fromRole":"<old role id>","toRole":"<new role id>"}}
```

This replaces the old role id in every `who`/`members` in the graph and saves one new version. It does not silently swap a disabled role. If the flow uses the role in several steps, say how many before proposing. If the target role does not exist in the roster, ask which role to use instead.

## Archive and restore (flow_archive / flow_restore)

Propose `flow_archive` or `flow_restore` with `flowId` (no expectedVersion needed):

```json
{"action":"flow_archive","label":"归档","details":{"requestId":"<new uuid>","flowId":"<flow id>"}}
```

Archiving does not delete the version chain and does not stop anything already running (there is no runner in this version). A restored flow can be read and saved again. The page's menu and these cards are the same action.

## New flow (flow_create)

When the user asks to start a new flow, propose `flow_create` with a name and, when you can draft one, a first graph. Without a graph the program writes a valid empty graph with one start and one end:

```json
{"action":"flow_create","label":"新建流程","details":{"requestId":"<new uuid>","name":"<name>","graph":{...}}}
```

Draft what the flow is for, its steps, who does what, inputs/outputs and likely outcomes from what the user said. Mark fields you drafted with `by: "kind"` / `goalBy: "kind"`; do not mark the user's own words. The user can edit everything in the editor before saving.

## 从做过的事提炼（新流程的第三张卡）

When the user comes from 「从做过的事提炼」 or asks to turn work they have done into a flow, do not count task titles yourself:

1. Read `aios_query` topic `work` and look at finished tasks (title, what was asked, what was delivered). Group by what the work actually was, not by identical titles: 「查竞品定价」 and 「整理三家价格」 can be the same job.
2. Pick the 2–5 jobs done at least twice, ordered by how often and how recently. Ask one `ask_user_question` card with one option per job; each label is the job name, and the description says 「做过 N 次」 plus the part that repeats. This selection card is Kind's; the page no longer lists candidates.
3. After the user picks one, read the reports of that job's tasks, separate what was the same every time (steps, order, inputs/outputs, who) from what changed, and draft one flow graph. Mark fields you inferred with `by: "kind"` / `goalBy: "kind"`; leave uncertain parts as a note or an info, do not invent.
4. Propose one `flow_create` card with the name and the drafted graph. The user confirms; the flow is a draft until the editor saves it.

## Share flows, roles and skills (share_export / share_import / share_delete)

These three actions are registered under this skill and cover flows, roles and skills. The page's 导出/导入/删掉这批 buttons call the same service functions; a card and a page button must produce the same result. Load this skill when the user asks to export, import or delete imported items on the flow, team or ability page.

- **Export** — read the current ids with `aios_query` (topics `flow`, `team`, `skill`), then propose one `share_export`:
  ```json
  {"action":"share_export","label":"导出","details":{"requestId":"<uuid>","items":[{"kind":"flow","id":"<flow id>"}]}}
  ```
  The card lists the file name (written to ~/Downloads), every item brought along (roles/skills used by the selection), what is not included (key, permissions, role knowledge) and what still needs a connection. Confirm writes one .aios file; do not say it is saved before the receipt.

- **Import** — the user must have dropped an `.aios` file into this Kind conversation. Propose one `share_import`:
  ```json
  {"action":"share_import","label":"导入","details":{"requestId":"<uuid>","mode":"copy"}}
  ```
  It reads the newest `.aios` attachment in the conversation and previews it with the same `share::preview` as the page. The card shows 带了什么 / 同名 / 权限和知识 / 要连什么, exactly like the page's preview. `mode` is `copy` by default (same-name items are saved alongside, never overwritten); use `version` only when the user says 「作为新版本」. If they later change their mind, propose a new card with the other mode. If there is no .aios attachment, say so and ask them to drop the file in; do not invent a path or use a file from another page.

- **Delete by source** — when the user asks to remove a batch they imported (「把导进来的那批删了」), propose one `share_delete`:
  ```json
  {"action":"share_delete","label":"删掉这批","details":{"requestId":"<uuid>","file":"<file name or from-name, or empty for the newest batch>"}}
  ```
  The card names the batch and every item it will remove, and says what will not be touched (items the user created; references show as ids). Read the card's file name back to the user; confirm calls the same `share_delete` as the page. Never delete a batch without this card.

## What not to do

- Do not run a flow, start a task, judge a branch, or schedule a run from here. Use the task tools and `aios-tasks` for that (D177).
- Do not write the flow store directly, and do not confirm or dismiss the card for the user.
- Do not invent role/skill ids or names, and do not replace a role silently.
- Do not claim a save or archive succeeded without the card receipt; read the flow back with `aios_query` topic `flow` and report the new version.
- Drafts are not listed as ready to use; a draft becomes a normal flow after its first save.
