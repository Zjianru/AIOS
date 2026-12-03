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

## What not to do

- Do not run a flow, start a task, judge a branch, or schedule a run from here. Use the task tools and `aios-tasks` for that (D177).
- Do not write the flow store directly, and do not confirm or dismiss the card for the user.
- Do not invent role/skill ids or names, and do not replace a role silently.
- Do not claim a save or archive succeeded without the card receipt; read the flow back with `aios_query` topic `flow` and report the new version.
- Drafts are not listed as ready to use; a draft becomes a normal flow after its first save.
