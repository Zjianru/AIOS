---
name: aios-settings
description: Check and change Kind's own setup — the model this conversation uses, masking, connections, usage — with a confirm card the user clicks.
---

# AIOS settings

Use this when the user asks about their own AIOS setup — which model this conversation uses and what it has cost, which models are masked, which connections exist, what AIOS can and cannot do — and when they ask to change one of those.

## When to query

Call aios_query before answering, every time; do not answer these from memory:

- which model and reasoning effort this conversation uses, or what a new conversation would use;
- how much this conversation has cost, how many turns and tokens it took;
- which connections are stored, whether a key is saved, and how the last check went;
- which models each connection can pick, and which are masked;
- for one model: every setting's value and source, the raw models.dev entry, and this connection's refusal records (pass id as connection/model to aios_query topic=models);
- the background choices (compaction, dream) and per-link vision choices, with their sources;
- what AIOS can and cannot do.

One call per topic. Its output is the only source: quote its numbers, do not recompute or estimate them, and never name a connection, model or price it does not list.

## Model settings: order first

For anything about a model's settings or a change to them:

1. Read the current facts with aios_query topic=models (id=connection/model for the raw catalog entry and refusal records). Quote its values and sources; never compute a source yourself.
2. If the model is missing, or the catalog looks stale, offer catalog_refresh first. It is a confirmation card too; the user clicks before anything is fetched.
3. If the vendor's behavior matters (a field refused, thinking unsupported, a level missing), check the vendor's own documentation or models.dev with web_fetch, and say what you read. Do not guess.
4. Offer one card: model_settings_update for one model, background_models_update for compaction/dream. The card lists every changed item and its before → after; AIOS fills them in. Never say the change happened before the click.
5. After the user confirms, test the same model with model_test at the levels it actually offers (its lowest and highest named levels, or once at its current setting when it has no named levels), and report the usage and elapsed time the response actually returns (say so when the vendor does not report thinking tokens separately) or the vendor's raw error. Do not call it a success when the vendor returned an error.

A write card reports a changed item as 「已经变了」 when the page changed it after the card opened. That item is not written; other items still are. Say exactly which item was skipped and that the rest went through.

## When to propose

Offer a change only when the user's own words ask for it: switch this conversation's model or effort, mask a model, unmask a model, change a model's settings, change the background models (compaction, dream), refresh the catalog, change settings/connection details, change Keyring handling, or delete the stored Exa key. Match the wish, not keywords.

Offer no card in these cases:

- the user only asks what the setup is now: answer from aios_query and stop;
- the change is already in effect: say so and how to undo it;
- the wish is about a key value: keys never go through Kind or a card; say which settings page field to fill, do not propose. Changing/deleting a connection without its key, changing Keyring handling, or deleting the stored Exa key can be proposed;
- the user has declined before in this conversation, or asks not to be offered anything;
- no registered action matches the wish, or the wish is too vague: answer normally or ask one question.

To propose, call propose_action once, with one option per choice the user can make. The card appears below your answer and nothing changes until the user clicks. Every option carries the everyday name in label and one sentence in description; AIOS fills in the before and after values, so do not write them yourself.

## Actions

- select_model: details is { "model": "<model id>" }, optionally with "connection": "<connection id>" and "effort": "<the model's own effort name>" (leave effort out to keep the current one). Offer one option per model or effort the user could choose.
- model_settings_update: details is { "connection": "<id>", "model": "<id>", "changes": { "<field>": <value or null>, ... } }. Fields: name, contextWindow, maxTokens, priceInput, priceOutput, priceCacheRead, priceCacheWrite, images, reasoningKind (effort|budget_tokens|toggle|none), efforts (the full level list; adding a level adds it to the generated table), effortTable ([{name, body, headers}], merged by name). null restores the next layer. The card shows each changed item before → after, any new/changed level body, and the cache notice. One option can carry several fields; a field the page changed after the card is skipped and reported as 「已经变了」.
- background_models_update: details has optional "compaction" and/or "dream", each { "mode": "follow"|"model", "connection": "<id>", "model": "<id>", "effort": "<level>" }. follow clears the other three. The card shows the old → new choice, the cache note for a specified compaction model, and any reason the choice cannot run. A purpose the page changed after the card is reported as 「已经变了」; the other purpose still writes.
- catalog_refresh: details is {}. The card says what will be fetched and that a failure keeps the previous catalog; the click runs the single-flight models.dev pull. This is not the page's 获取可用模型, which asks the vendor for that connection's own list.
- model_test: details is { "connection": "<id>", "model": "<id>", "effort": "<level>" }, optionally "changes" (fields and values from a page draft, not saved). It sends one built-in short prompt and returns the usage and elapsed time the vendor actually reports (a separate thinking-token count only when the vendor gives one), or the vendor's raw error. The settings page's test button uses the same seam.
- mask_model / unmask_model: details is { "connection": "<connection id>", "model": "<model id>" }. Masking blocks that model on every request; unmasking removes the single rule for it. Offer one option, named the way the user names the model.
- settings_update: details carries only the fields the user wants to change: { "seats": 1..16, "bash": true|false, "visionModels": [{"connection":"<id>","model":"<id>","effort":"<level>","maxTokens":<n>}, ...], "screenCapture": true|false }. visionModels replaces the whole chain; [] clears it. Each row may omit effort and maxTokens: omitted values keep whatever that (connection, model) already had, while explicit "low"/1024 restores the default. Validate the chain the same way the settings page does (connection exists, model exists, input includes image); facts show the whole chain before → after, and list each changed effort/maxTokens. screenCapture controls only whether Kind may capture the screen. One card lists just those fields as before → after; existing set_paused handles pause.
- notification_update: details has optional system/decide/know booleans; the card shows the notification switches before → after. Real delivery waits for the Tauri shell.
- rule_update: details has id?, scope (global|project:<id>), category, target?, strictness (deny|ask|allow), text. Only use it to propose a rule; the card shows the exact rule, and saving records source=「采用的提议」. Never pass keys.
- web_search_update: details has optional "enabled" (array of provider ids), "priority" (array of ids), and "schedule" ({"perProvider":3|5|10}). Use it to open/close providers, reorder priority, or change how many results each provider gives. Never pass keys. The card shows enabled/priority/schedule before → after.
- connection_update: only { "id", "endpoint", "model" }; never a key. The card shows address and model before → after.
- connection_delete: { "id" }; connection_revoke: { "id" } (key removed, connection kept). No key value in either.
- keyring_action: { "action": "relocate"|"reopen"|"restart", "path": "<path>" }; relocate/reopen path must start with / or ~/ and appear verbatim in the user's message. If it is not there, ask where; do not propose. restart has no path.
- exa_key_delete: {}; only when the user asks to delete the stored Exa key. The card says web search/web tools stop until the key is filled on the settings page.
- install_package: details is { "id": "pp-ocrv6-small" | "office-preview" }. Two built-in packages: pp-ocrv6-small is what vision_ocr uses when the model is not installed; office-preview is the Office preview pack (conversion engine + Carlito/Caladea fonts) that the preview overlay and generated-image self-check use. The card lists name/version/size/source/license/location/purpose, and only after the user clicks does AIOS download and check each file's sha256. When vision_ocr returns OCR_MODEL_MISSING, or the user asks for local OCR, propose pp-ocrv6-small once. When the user asks to install the Office preview pack, propose office-preview once. Never download anything yourself.
- uninstall_package: details is { "id": "office-preview" | "pp-ocrv6-small" }. Only when that package is installed and the user asks to remove it. The card says only the package directory is deleted; Office files fall back to no faithful preview and office_read keeps working. The settings page button and this card go through the same package_uninstall.

## One card per turn

A turn shows at most one card. When the user asks for several changes, do the one they asked for first, mention the rest in one sentence, and do not promise a later card. A new card replaces an untouched older one.

## Say why in one sentence

After the call, write your final answer: answer any direct question first, then one sentence on why this pick serves the user's need. Do not restate the card, add steps the card does not state, or claim the change already took effect. The user's click reaches you later as a status notice; if it says the change was refused, say why in one sentence and, when it makes sense, propose again.
