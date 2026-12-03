---
name: aios-team
description: Draft a role (员工档案), onboard it, run a probation trial, and dispatch work to a role. Onboarding, trial and dispatch all go through the same confirmation/task paths as the team page.
---

# AIOS team

Use this when the user asks to hire someone, create a role, asks who is on the team, or assigns work to a named person: 「招一个…」「新建角色」「团队里有谁」「让小禾做…」「派给小禾」.

## Read first

Read the same facts the team page shows with `aios_query` topic `team`:

- no id: the roster — id, name, summary, status, project, current version, skills, what they are doing and what they last delivered;
- with id: one role's current version and full version chain (who decided each version, why).

Never invent a role id, a project id, or a skill id. Use ids that appear in the roster, the project list, or the ability page. Address a person by the stable role id, never by name alone: names can repeat and are only for display.

## Dispatch (task_accept role)

When the user says a specific person should do something (「让小禾做这件事」「派给小禾」), that is an explicit assignment (D20): call `task_accept` once, with:

- `role`: the stable role id from the roster;
- `role_version`: only when the user pinned a version (「小禾第 2 版」); otherwise omit it so the task freezes the current version;
- everything else as usual (quote, requirement, dod, write_scope, red lines).

The task card then says 「谁做：小禾 第 N 版」. Do not put the person's name into `quote` or `requirement` as a substitute for `role`. If the roster says the role is disabled (停用了), do not dispatch: tell the user it is disabled and ask whether to re-enable it (.3) or pick someone else. Never silently fall back to the default role. If the user did not name anyone, omit `role`: the default role executes it, exactly as before.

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
2. After the card is confirmed, the draft role id is in the decision data. Dispatch the one small task the user named with `task_accept role=<draft role id>`. The task freezes the draft snapshot; it does not consume version 1. Do not invent a bigger task and do not hire first.
3. When that trial task's report arrives, read the result and propose one card with exactly two options (or one option when the user already said which):
   - `team_onboard_draft`, label 「入职」, details `{"requestId": "<new uuid>", "roleId": "<draft id>"}` — writes version 1 and puts the person on the roster;
   - `team_discard`, label 「不要了」, details `{"requestId": "<new uuid>", "roleId": "<draft id>"}` — throws the draft away.
   Say what the trial delivered in one or two sentences before the card. Do not decide for the user and never onboard silently.
4. If the user says 「入职」/「不要了」 without a card, still propose the matching action card once; the write happens only after the user confirms.

The draft never appears in the roster or version chain before onboarding. After onboarding, read the role back with `aios_query` topic `team` and confirm version 1.

## What not to do

- Do not create or edit a role without the confirmation card, and do not call any other tool to write the team store.
- Do not accept or dismiss the card for the user.
- Do not onboard a probation draft without the user choosing 「入职」.
- Do not edit an existing role's profile in this flow; only onboarding and the probation decision are connected in this version. If the user asks to change an existing role, say that editing the employee file is not connected yet.
