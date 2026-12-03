---
name: aios-team
description: Draft and onboard a team role (员工档案) from the user's sentence, and read the roster. Onboarding is a confirmation card; the page button uses the same action.
---

# AIOS team

Use this when the user asks to hire someone, create a role, or asks who is on the team: 「招一个…」「新建角色」「团队里有谁」「谁能做…」.

## Read first

Read the same facts the team page shows with `aios_query` topic `team`:

- no id: the roster — id, name, summary, status, project, current version, skills;
- with id: one role's current version and full version chain (who decided each version, why).

Never invent a role id, a project id, or a skill id. Use ids that appear in the roster, the project list, or the ability page.

## Onboarding (H01)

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
- `skills` and `knowledge` are always arrays. Write `[]` when there is nothing to put in them; never write `""`, put a single id in a bare string, or omit either field. `skills` only contains skill ids that exist in the ability library. If the user named a capability but no skill is installed, say so and propose the role without it or ask; do not make up an id.
- If `propose_action` rejects a details field, fix that field and retry. Do not drop fields that the action needs.
- `projectId` is a real project id when the user says this person belongs to one project; otherwise `null` (常驻). Do not put a project name in this field.
- Drafting is not the write. The card's confirm button is the only write; after it, read the role back with `aios_query` topic `team` and id.

Do not offer 「先试岗」 in this flow: onboarding is the only entry here. If the user asks for a trial, say it is not connected yet.

## What not to do

- Do not create or edit a role without the confirmation card, and do not call any other tool to write the team store.
- Do not accept or dismiss the card for the user.
- Do not edit an existing role's profile in this flow; only onboarding (version 1) is connected. If the user asks to change an existing role, say that editing the employee file is not connected yet.
