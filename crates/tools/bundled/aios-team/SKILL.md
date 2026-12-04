---
name: aios-team
description: Draft a role (员工档案), onboard it, revise it, enable or disable it, run a probation trial, and dispatch work to a role. Onboarding, revision, status, trial and dispatch all go through the same confirmation/task paths as the team page.
---

# AIOS team

Use this when the user asks to hire someone, create or change a role, enable or disable a role, asks who is on the team, or assigns work to a named person: 「招一个…」「新建角色」「把小禾的做法改成…」「先停用它」「团队里有谁」「让小禾做…」「派给小禾」.

## Read first

Read the same facts the team page shows with `aios_query` topic `team`:

- no id: the roster — id, name, summary, status, project, current version, skills, what they are doing and what they last delivered;
- with id: one role's current version and full version chain (who decided each version, why), plus the six pages' derived facts: joinedAt, active (手上的事), works (履历，结果词/打回原因/交付), stats, skillProblems (which skills cannot be used now and why). These are derived from tasks that carry the role id; do not keep a second copy.

Never invent a role id, a project id, or a skill id. Use ids that appear in the roster, the project list, or the ability page. Address a person by the stable role id, never by name alone: names can repeat and are only for display.

## Dispatch (task_accept role)

When the user says a specific person should do something (「让小禾做这件事」「派给小禾」), that is an explicit assignment (D20): call `task_accept` once, with:

- `role`: the stable role id from the roster;
- `role_version`: only when the user pinned a version (「小禾第 2 版」); otherwise omit it. The task records the role id; each attempt resolves the role's current version when it starts, and one attempt keeps the version it started with;
- everything else as usual (quote, requirement, dod, write_scope, red lines).

Once that attempt starts, the task card says 「谁做：小禾 第 N 版」, N being the version that attempt resolved; before it starts it says 「谁做：小禾」 (or the pinned version). Do not put the person's name into `quote` or `requirement` as a substitute for `role`. If the roster says the role is disabled (停用了), do not dispatch: tell the user it is disabled and ask whether to re-enable it (.3) or pick someone else. Never silently fall back to the default role. If the user did not name anyone, omit `role`: the default role executes it, exactly as before.

For a task graph, pass `role` on each subtask that belongs to a person. A read-only check step (milestone or program gate) cannot be assigned to a role.

## Onboarding (H01, team_onboard)

The user describes a person in one sentence. Draft the full profile yourself (do not show a blank form), then call `propose_action` once with one option:

```json
{
  "action": "team_onboard",
  "label": "让 TA 入职",
  "details": {
    "requestId": "<one UUID for this draft; reuse the same one when retrying>",
    "name": "<name>",
    "color": "",
    "summary": "<one sentence: what this person is for>",
    "responsible": "<what they are responsible for>",
    "how": "<how they work>",
    "selfCheck": "<what they check before handing over>",
    "notDo": "<what they must not do>",
    "skills": [],
    "model": null,
    "writeFiles": false,
    "runCommands": false,
    "knowledge": [],
    "projectId": null,
    "originalWords": "<the user's sentence, verbatim>"
  }
}
```

Rules for the draft:

- `originalWords` must be a contiguous substring of what the user typed. It becomes version 1's 「为什么」. Never paraphrase it.
- `responsible`, `how`, `selfCheck`, and `notDo` are the profile's four working fields. Fill all four: what the role owns, how it works, what it checks before handing over, and what it must not do. Do not leave them empty or omit them to make the card smaller.
- `requestId` must be unique per draft. If the card is re-proposed for the same draft, reuse it; the program applies the write once.
- `model` `null` means follow Kind. Only fill it when the user picked a connection/model by name.
- `writeFiles` and `runCommands` default to false. Leave them false unless the user explicitly asked this role to write files or run commands; running commands is a separate large permission the user must accept.
- `skills` and `knowledge` are always arrays. Write `[]` when there is nothing; never write `""`, put a single id in a bare string, or omit either field. `skills` only contains skill ids that exist in the ability library. If the user named a capability but no skill is installed, say so and propose the role without it or ask; do not make up an id.
- If `propose_action` rejects a details field, fix that field and retry. Do not drop fields that the action needs.
- `projectId` is a real project id when the user says this person belongs to one project; otherwise `null` (常驻). Do not put a project name in this field.
- Optional fields stay optional: omit them when there is no value, and never write the string `"null"` into any field.
- Drafting is not the write. The card's confirm button is the only write; after it, read the role back with `aios_query` topic `team` and id.

## Probation (先试岗)

When the user wants to try someone before hiring (「先试岗」「让它先做一件小事」):

1. Draft the same full profile as above, then call `propose_action` with action `team_probation` and the same `details` shape. The action writes a draft role: status 试岗, not in the roster, no formal version. Reuse one `requestId` on retry.
2. After the card is confirmed, the draft role id is in the decision data. Pick one small task yourself from the draft's four working fields and the user's original sentence, then call `task_accept role=<draft role id>`. Clicking 「先试岗」 is the explicit assignment (D20): do not ask the user to name the small task first. The task records the draft snapshot; it does not consume version 1. Do not invent a bigger task and do not hire first. If you truly cannot pick one small, clear task, ask one short question in the Kind conversation instead.
   - `quote` must be a contiguous substring of the user's message. On a trial you chose the small task yourself, so quote the user's trial words (for example 「先试岗」 or their original sentence), not the task you invented. `requirement` and `dod` are the trial task you picked.
3. When that trial task's report arrives, read the result and propose one card with exactly two options (or one option when the user already said which):
   - `team_onboard_draft`, label 「入职」, details `{"requestId": "<new uuid>", "roleId": "<draft id>"}` — writes version 1 and puts the person on the roster;
   - `team_discard`, label 「不要了」, details `{"requestId": "<new uuid>", "roleId": "<draft id>"}` — throws the draft away.
   Say what the trial delivered in one or two sentences before the card. Do not decide for the user and never onboard silently.
4. If the user says 「入职」/「不要了」 without a card, still propose the matching action card once; the write happens only after the user confirms.

The draft never appears in the roster or version chain before onboarding. After onboarding, read the role back with `aios_query` topic `team` and confirm version 1.

## Revise (H03, team_revise)

When the user asks to change an existing role (name, the four working fields, skills, model, permissions, knowledge), propose one card with action `team_revise`. Read the role first and send the **complete** new profile, not only the changed fields:

```json
{
  "action": "team_revise",
  "label": "保存第 N+1 版",
  "details": {
    "requestId": "<new uuid for this save; reuse it on retry>",
    "roleId": "<role id>",
    "expectedVersion": <the role's currentVersion you read>,
    "name": "<name>",
    "color": "<keep unless changing>",
    "summary": "<one sentence>",
    "responsible": "<four working fields: keep or change>",
    "how": "<…>",
    "selfCheck": "<…>",
    "notDo": "<…>",
    "skills": ["<skill id>"],
    "model": null,
    "writeFiles": false,
    "runCommands": false,
    "knowledge": [],
    "projectId": null,
    "changeSummary": "<the actual difference, one sentence>",
    "changeReason": "<why, from what the user said; never invent>",
    "decidedBy": "kind-approved"
  }
}
```

- `expectedVersion` is mandatory. If the user changed the file in another page in the meantime, the save is rejected and the page keeps its draft; re-read the role and propose again from the new version. Do not retry the old expectedVersion.
- `changeSummary` states the difference (e.g. 「加了技能 web-access，打开跑命令」), not the whole profile. `changeReason` is the user's reason; if the user did not give one, ask for one sentence before proposing. Never fill it with a guess.
- Every save makes a new version and records the difference, the reason and 「Kind 起草，你点头」. The write only happens when the user confirms the card. A running attempt keeps the version it started with; the next attempt on the same task (redo, continue, or a new message) resolves the current version and uses it. That attempt's card says the new N.
- Skills: the ability page and the employee file's equipment page write through this same action. Do not keep a second skill list on the role; read the current version's `skills`.
- Rules are not part of the role (D145): the role keeps the global and project rules read-only. Do not propose a change to rules here; send the user to 设置 › 规则.

## Try one thing again (试岗重做最近一件)

When the message from the employee file says the user picked a finished task and asks to redo it, it carries the original requirement, DoD and role id. Call `task_accept` once with the same requirement and DoD, the same role id, and a title like 「重做：<原任务名>」. After the report arrives, compare the two deliveries yourself and tell the user the difference in a few sentences; do not build a second comparison page and do not write the comparison into the employee file.

## Enable and disable (H06, team_set_status)

When the user says 「停用」「重新启用」 for a role, propose one card with action `team_set_status`:

```json
{"action":"team_set_status","label":"停用","details":{"requestId":"<new uuid>","roleId":"<role id>","status":"disabled"}}
```

- `status` is only `disabled` or `active`. A probation draft is not enabled/disabled here; it is onboarded or discarded.
- Disabling stops new dispatch, but tasks already running finish. Do not dispatch to a disabled role and do not fall back to the default role.
- Re-enabling does not revive old tasks; the user has to agree again. Propose the card (or the page button) once and then read the role back.

## 分享角色（share_export / share_import / share_delete）

Roles use the same three cards as flows. Load `aios-flows` first (its Share section has the full details), then propose:

- `share_export` with `items: [{"kind":"role","id":"<role id>"}]` after reading the role id and the skills it uses; the card lists the skills brought along and what is not included.
- `share_import` after the user drops an `.aios` file into this conversation; the card is the same preview as the team page (带了什么 / 同名 / 权限和知识 / 要连什么). Imported roles land as probation drafts and the result offers 「入职」; permissions stay off.
- `share_delete` with the imported file name or the batch id; the card names every item it will remove.

Never say an import happened before the card receipt. The team page's 导入/导出 buttons and these cards go through the same service functions.

## What not to do

- Do not create, revise, enable or disable a role without the confirmation card, and do not call any other tool to write the team store.
- Do not accept or dismiss the card for the user.
- Do not onboard a probation draft without the user choosing 「入职」.
- Do not rewrite `originalWords` or `changeReason` from memory; quote what the user actually said.
