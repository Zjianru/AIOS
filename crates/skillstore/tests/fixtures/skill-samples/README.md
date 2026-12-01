# Skill samples

Real, publicly licensed skill / prompt files, one per shape. Every file under a sample folder is the upstream content byte-for-byte (verified: `git hash-object` of each copied file equals the upstream blob id at the recorded commit; 0 mismatches across all 12 folders). Nothing was edited.

- Collected 2026-11-28 by shallow/full clones into `/tmp/claude-skillsrc` (deleted afterwards). Nothing from upstream was executed or installed.
- `_licenses/` holds verbatim upstream LICENSE files for samples whose folder does not carry its own license file. It is not part of any sample.
- `MANIFEST.sha256`: sha256 of every copied file (sample folders + `_licenses/`), relative to this directory. Check with `shasum -a 256 -c MANIFEST.sha256`.
- File count / bytes below = regular files in the sample folder (`find <folder> -type f`, sum of `stat -f %z`).

| # | Shape | Folder | Upstream (repo + path) | Commit | License (SPDX + verified file) | Files | Bytes | Note |
|---|---|---|---|---|---|---|---|---|
| 1 | single-file | `single-file/` | https://github.com/obra/superpowers `skills/verification-before-completion` | `22f0b463e7a5e579904dd6211a520321035526f7` | MIT, repo-root `LICENSE` (copy: `_licenses/obra-superpowers.LICENSE`) | 1 | 3646 | Folder holds only `SKILL.md`. |
| 2 | script-heavy | `script-heavy/` | https://github.com/obra/superpowers-skills `skills/collaboration/remembering-conversations` | `cdcd624ad3fd8026deb692e565351854569798dd` | MIT, repo-root `LICENSE` (copy: `_licenses/obra-superpowers-skills.LICENSE`) | 29 | 207908 | 3 dir levels (`tool/src`, `tool/hooks`, `tool/prompts`); 17 scripts (`.ts`, `.sh`, extensionless executables such as `tool/index-conversations`, `tool/hooks/sessionEnd`); also `package.json`, `package-lock.json`, a dotfile `tool/.gitignore`. Repo is archived upstream. Chosen over the suggested anthropics `skill-creator` (18 files, 9 `.py`), which is smaller. |
| 3 | binary | `binary/` | https://github.com/anthropics/skills `skills/canvas-design` | `e4bb5d960d87126ff3b3a8af1a104b7db67560ba` | Apache-2.0, `skills/canvas-design/LICENSE.txt`; fonts OFL-1.1, `canvas-fonts/*-OFL.txt` (27 files) | 83 | 5554003 | 54 `.ttf` fonts (largest ~191 KB). `IBMPlexSerif-*` and `InstrumentSerif-*` have no `-OFL.txt` beside them; their OFL-1.1 grant is only in the font `name` table (IDs 13/14). |
| 4 | missing-ref | `missing-ref/` | https://github.com/obra/superpowers `skills/writing-skills` | `153d6186c5c35e29ee2be2e4a9ecc1a1e2899bfc` (2026-07-23) | MIT, repo-root `LICENSE` (copy: `_licenses/obra-superpowers.LICENSE`) | 7 | 107376 | `SKILL.md` line 12 links `../using-superpowers/references/claude-code-tools.md` and `../using-superpowers/references/copilot-tools.md`; neither file exists at this commit (deleted in `e7ddc25` 2026-06-30, re-added in `5bf4e78` 2026-09-18). The sibling links `codex-tools.md` / `gemini-tools.md` on the same line do exist. The targets sit outside the skill folder (`../`), so they are missing from the folder and from the whole repo at this commit. The quoting line is given verbatim below the table. |
| 5 | no-frontmatter | `no-frontmatter/` | https://github.com/anthropics/skills `skills/claude-api` | `ca1e7dc13c0ab5e2dfaa6de71991cd951b8f1cf2` (2026-04-08, "Update claude-api skill with Managed Agents guidance (#891)") | Apache-2.0, `skills/claude-api/LICENSE.txt` | 39 | 414313 | `SKILL.md` has no YAML frontmatter at all (no `name`, no `description`); line 1 is `# Building LLM-Powered Applications with Claude`. Later commits restored the frontmatter. |
| 6 | readme-only | `readme-only/` | https://github.com/yokoffing/ChatGPT-Prompts (whole repo) | `cb6b625e968fcfac89029ae71e0ad56e84dd642a` | CC0-1.0, repo-root `LICENSE` | 3 | 46494 | Prompt repo with only `README.md` (+ `LICENSE`, `.github/FUNDING.yml`); no `SKILL.md`. README says "use the prompts in the README.md file as input". It is a prompt collection, not a single skill. Repo is archived upstream. |
| 7 | prompt-md | `prompt-md/` | https://github.com/wshobson/commands `tools/onboard.md` | `fb091adb62800c7109cdbef47e5d6f55769e99f9` | MIT, repo-root `LICENSE` (copy: `_licenses/wshobson-commands.LICENSE`) | 1 | 810 | Claude Code slash-command file; frontmatter only `model: claude-sonnet-4-0`, body uses `$ARGUMENTS`. Repo is archived upstream. |
| 8 | cursor-mdc | `cursor-mdc/` | https://github.com/PatrickJS/awesome-cursorrules `rules/rust-general.mdc` | `b044f956f021b6e8877f16781bcfc466a6a120e9` | CC0-1.0, repo-root `LICENSE` (copy: `_licenses/PatrickJS-awesome-cursorrules.LICENSE`) | 1 | 2218 | Frontmatter `description`, `globs` (array), `alwaysApply: false`. |
| 9 | multi-skill | `multi-skill/` | https://github.com/obra/superpowers `skills/` (15 skills) | `22f0b463e7a5e579904dd6211a520321035526f7` | MIT, repo-root `LICENSE` (copy: `_licenses/obra-superpowers.LICENSE`) | 14 | 108527 | Copied in full: `brainstorming/`, `systematic-debugging/`. Index below. |
| 10 | oversized-or-nonutf8 | `oversized-or-nonutf8/` | https://github.com/anthropics/skills `skills/claude-api` | `e4bb5d960d87126ff3b3a8af1a104b7db67560ba` | Apache-2.0, `skills/claude-api/LICENSE.txt` | 96 | 2079868 | Large text file: `shared/model-migration.md`, 346255 bytes. 27 dirs, 9 language subtrees. No non-UTF-8 file was found in any scanned repo, so this sample covers "oversized" only. |
| 11 | status-report | `status-report/` | https://github.com/anthropics/skills `skills/internal-comms` | `e4bb5d960d87126ff3b3a8af1a104b7db67560ba` | Apache-2.0, `skills/internal-comms/LICENSE.txt` | 6 | 22393 | Status reports, leadership/3P updates, newsletters, FAQ; `examples/` has 4 format guides. |
| 12 | wechat-layout | `wechat-layout/` | https://github.com/aiworkskills/wechat-article-skills `skills/aws-wechat-article-formatting` | `ca036f75f4bac4fcefe6eaedd8d22d97bf8c92ca` | Apache-2.0, repo-root `LICENSE` (README "## License" also says Apache 2.0; copy: `_licenses/aiworkskills-wechat-article-skills.LICENSE`) | 82 | 220789 | 公众号排版: Markdown → 微信后台可粘贴 HTML, multiple themes; 71 `.yaml` theme/component files, 2 `.py`, 2 `.svg`. The folder's `skill.json` declares `"license": "MIT"`, which differs from the repo LICENSE (Apache-2.0). Both permit redistribution. |

## missing-ref: quoting line (`missing-ref/SKILL.md`, line 12, verbatim)

```text
**Personal skills live in your runtime's skills directory** — see [claude-code-tools.md](../using-superpowers/references/claude-code-tools.md), [codex-tools.md](../using-superpowers/references/codex-tools.md), [copilot-tools.md](../using-superpowers/references/copilot-tools.md), or [gemini-tools.md](../using-superpowers/references/gemini-tools.md) for the path on your runtime. Codex, Copilot CLI, and Gemini CLI all also recognize `~/.agents/skills/` as a cross-runtime alias.
```

Check: `git cat-file -e 153d6186c5c3:skills/using-superpowers/references/claude-code-tools.md` fails (same for `copilot-tools.md`); `codex-tools.md` and `gemini-tools.md` succeed.

## Multi-skill index (obra/superpowers @ `22f0b463e7a5e579904dd6211a520321035526f7`, MIT)

The repo has 15 skill dirs under `skills/`. The first 12, in alphabetical order, are listed below with their frontmatter `description` copied verbatim. The other 3 are `verification-before-completion` (shape 1 sample), `writing-plans` and `writing-skills`.

| Skill dir | description (verbatim) |
|---|---|
| brainstorming | "You MUST use this before any creative work - creating features, building components, adding functionality, modifying behavior, or planning anything new, in software or out of it (a talk, a business, a renovation)." |
| diagnosing-superpowers | Use when a superpowers session went wrong and your human partner wants to know why — repeated work, ignored plans, stumbles, poor results, a skill that didn't fire, "it took too long", "why is it so expensive", "what is it doing" — or wants to build a bug report for the superpowers maintainers, for the current session or a past one identified by id or path, on any harness. |
| dispatching-parallel-agents | Use when facing 2+ independent tasks that can be worked on without shared state or sequential dependencies |
| executing-plans | Use when executing an implementation plan in the current session as the implementer yourself — your human partner chose inline execution, or no subagent tool is available |
| finishing-a-development-branch | Use when implementation is complete, all tests pass, and you need to decide how to integrate the work |
| receiving-code-review | Use when receiving code review feedback, before implementing suggestions, especially if feedback seems unclear or technically questionable - requires technical rigor and verification, not performative agreement or blind implementation |
| requesting-code-review | Use when completing tasks, implementing major features, or before merging to verify work meets requirements |
| subagent-driven-development | Use when executing implementation plans with independent tasks in the current session |
| systematic-debugging | Use when encountering any bug, test failure, or unexpected behavior, before proposing fixes |
| test-driven-development | Use when implementing any feature or bugfix, before writing implementation code |
| using-git-worktrees | Use when starting feature work that needs isolation from current workspace or before executing implementation plans - ensures an isolated workspace exists via native tools or git worktree fallback |
| using-superpowers | Use when starting any conversation - establishes how to find and use skills, requiring skill invocation before ANY response including clarifying questions |

## Licensing caveats (未验证)

- `binary/`: `IBMPlexSerif-*.ttf` and `InstrumentSerif-*.ttf` carry OFL-1.1 only in font metadata. OFL allows the license to sit in "machine-readable metadata fields", so this is probably fine, but there is no separate license text beside them. 未验证.
- `readme-only/`: the repo is CC0, but the README quotes prompts that may come from third parties (it links YouTube/Twitter sources). Whether the author held rights to waive all of them is 未验证.
- `wechat-layout/`: `skill.json` says MIT while the repo LICENSE is Apache-2.0. We treat Apache-2.0 as governing. 未验证 which one the author intended.
- anthropics/skills: the brief said the docx/pdf/pptx/xlsx skills are not open-licensed. At `e4bb5d96`, both its README ("These are also open source (Apache 2.0)") and `skills/docx/LICENSE.txt` say Apache-2.0. As instructed, none of them were taken.

## Scan notes (how the non-obvious shapes were found)

- missing-ref: the HEAD of anthropics/skills, obra/superpowers, obra/superpowers-skills, openai/skills, anthropics/claude-plugins-official, K-Dense-AI/claude-scientific-skills and alirezarezvani/claude-skills was scanned for markdown links and backticked relative paths outside code fences. Every hit was an example placeholder, an output file, or a path outside the skill by design. So the full history of anthropics/skills (64 commits) and obra/superpowers (687 commits) was scanned too. The pick above is the only plain markdown link whose target was really absent from the repo.
- no-frontmatter: at HEAD, all SKILL.md files in the collections above had both `name` and `description` (including 10,087 in sickn33/antigravity-awesome-skills, 928 in davila7/claude-code-templates and 501 in alirezarezvani/claude-skills). A history scan of anthropics/skills found the `ca1e7dc` state used here.
- oversized-or-nonutf8: no non-UTF-8 `.md/.txt/.py/.json/.mdc/.csv` file was found in any cloned repo. The largest licensed text file in a skill was `figma-use/references/plugin-api-standalone.d.ts` (450 KB) in openai/skills, but it falls under the Figma Developer Terms, not an open license, so it was rejected.
