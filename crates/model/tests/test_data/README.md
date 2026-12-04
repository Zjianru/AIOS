# 目录测试样本

`models.dev-20261204.json` 从 models.dev 的真实 `api.json` 原样截取：

- URL：https://models.dev/api.json
- 截取日期：2026-12-04 20:51 +08:00（本机时间）
- 顶层就是厂商 id → 厂商；保留的厂商：`deepseek`、`minimax`、`minimax-cn`、`xai`、`modelis`
- 每个厂商对象是原文里的字节切片，没有改字段；只是把顶层对象换成这五个键。
- 整份原文 sha256：`34cbb1d5c62bf6c4e7d36d21050f3c0f893ed395896336198091b4c56c8dbd4e`

重新截取（会改变样本内容和上面的日期）：

```sh
curl -fsS https://models.dev/api.json -o /tmp/models.dev-api.json
python3 - <<'PY'
import json

raw = open('/tmp/models.dev-api.json', encoding='utf-8').read()
i, n = 1, len(raw)
spans = {}
while i < n:
    while i < n and raw[i] in ' \t\r\n,': i += 1
    if raw[i] == '}':
        break
    key_start = i
    i += 1
    while raw[i] != '"':
        i += 2 if raw[i] == '\\' else 1
    key = json.loads(raw[key_start:i + 1])
    i += 1
    while raw[i] in ' \t\r\n': i += 1
    i += 1  # colon
    while raw[i] in ' \t\r\n': i += 1
    value_start, depth, in_string = i, 0, False
    while i < n:
        c = raw[i]
        if in_string:
            if c == '\\': i += 2; continue
            if c == '"': in_string = False
        else:
            if c == '"': in_string = True
            elif c in '{[': depth += 1
            elif c in '}]':
                depth -= 1
                if depth == 0:
                    i += 1
                    break
        i += 1
    spans[key] = raw[value_start:i]
keep = ['deepseek', 'minimax', 'minimax-cn', 'xai', 'modelis']
out = '{' + ','.join('"%s":%s' % (k, spans[k]) for k in keep) + '}'
open('crates/model/tests/test_data/models.dev-20261204.json', 'w', encoding='utf-8').write(out)
PY
```

样本里的 MiniMax-M4（厂商 `minimax-cn` 和 `minimax`）带
`reasoning: true` 和 `reasoning_options: [{type: effort, values: [low, medium, high, xhigh, max]}]`；
`modelis` 的 `qwen/qwen3.7-plus` 只有 `toggle + budget_tokens`，是「没有档位」的样本。
