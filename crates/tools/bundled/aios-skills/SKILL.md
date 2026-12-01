---
name: aios-skills
description: 什么时候改技能的复制版、上游新版几处选择不一致时怎么给一处留旧版；这些都要出确认卡，用户点了才做。
---

# 技能：改复制版、钉旧版

用户说「把某个技能改成…」「这处先别更新」「用旧版」时先看这里。

## 先看事实

- 技能页（#ability:<id>）的三标签：概况、文件、版本。原件来源/版本、直接用原件的地方、每份复制版和改动都从页面读；别凭记忆报版本号。
- 「等你」里的技能上游新版在现在页（#now）；页面上的四处选择是用户的，Kind 不改用户已经点过的选择。
- 复制版改动的原文用 read 读当前文件；引文必须逐字找到，核不上的不写。

## 改复制版：skill_copy_change 卡

用户明确说要把某一份改成什么，并且说清改哪一处（个人份或某个项目）、哪个文件之后：

1. 先用 aios_query 或技能页确认技能 id、位置、目标文件当前内容。
2. 用 propose_action 出一张卡：action 写 `skill_copy_change`，details 带 `skillId`、`place`（personal 或 project:<id>）、`path`、`text`（改完的整份文件）、`what`、`why`。
3. 卡上会由程序填技能、位置、文件、现在的版本和前 80 字；用户点了才写。第一次改时程序会先建那一处的复制版。
4. 写完页面会重读；撤销在版本标签里由用户点，Kind 不替用户撤。

不要直接写技能目录，不要一次改多个文件；一个确认卡只改一个文件。

## 查新版：skill_upstream_check

用户问「这个技能有没有新版」时，用 `skill_upstream_check` 工具：带 `skillId` 查一个，不带就查所有配了 GitHub 来源的技能。没有定时器，也没有 24 小时间隔；启动时程序自己查一次，用户让你查时再查。工具返回 new_version 时，现在页的「等你决定」里会出现这一条；四处选择是用户的，不要替用户选。

## 上游新版要留旧版：skill_copy_pin 卡

几处选择不一致，或用户说某一处要留在旧版时：

1. 先跟用户确认是哪一处（personal 或 project:<id>）、留哪一版。版本从技能页的原件版本读，不猜。
2. 用 propose_action 出一张卡：action 写 `skill_copy_pin`，details 带 `skillId`、`place`、`version`、`reason`（用户为什么留旧版）。
3. 卡第一行是「这是你的判断」。钉完之前原件不换，「等你」那条不撤；用户没点就一直等。
4. 钉完后这一处出现复制版，原件才能换新版。不要自己写「已处理」状态，也不要替用户选。

## 合并冲突：skill_merge_resolve

用户选了「更新保留我的改动」、程序又报了冲突（needs_merge）时：

1. 用 `skill_merge_resolve` 工具，带 `upstreamId`（从 aios_query 的 skill 主题或现在页读，不猜），读出每个冲突文件的 base/ours/theirs 和冲突区间。二进制、超大、删改、权限冲突只给事实，没有文本。
2. 按用户看过的内容选：
   - 文本冲突：`hunks` 里每段选 `ours`/`theirs`/`text`；也可以整份选 `ours`/`theirs`/`text`。
   - 二进制/超大/删改/权限：整份选 `ours`/`theirs`/`delete`。
3. 用 `propose_action` 出 `skill_merge_resolve` 卡，details 带 `upstreamId`、`what`（一句改了什么）、`resolutions`（每项带 `place`、`path`、`choice`，必要时 `text` 或 `hunks`）。
4. 卡上由程序列每处冲突和你的选法；用户点了才写。程序重组、校验没有冲突标记，只写复制版，不写不冲突的文件；还有一处没回填就都不写，也不留半成品。
