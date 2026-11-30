-- T131.7 查询 3：按模型和工具汇总耗时与花费。
-- 用法：AIOS_MONITOR_DIR=<数据目录>/monitor AIOS_CATALOG=crates/model/src/catalog/snapshot.json duckdb < model_tool_summary.sql
-- 价来自 crates/model/src/catalog/snapshot.json（models.dev 快照；美元/百万 token）。
-- catalog 没有这个模型的价格、或工具行（工具没有价格）时，花费列写「未知」，不补 0。
WITH events AS (
  SELECT *
  FROM read_json(
    getenv('AIOS_MONITOR_DIR') || '/*.jsonl*',
    format = 'newline_delimited',
    compression = 'auto_detect',
    union_by_name = true
  )
),
chat AS (
  SELECT
    json_extract_string(attributes, '$."gen_ai.provider.name"') AS provider,
    json_extract_string(attributes, '$."gen_ai.request.model"') AS model,
    CAST(json_extract(attributes, '$."gen_ai.usage.input_tokens"') AS BIGINT) AS input_tokens,
    CAST(json_extract(attributes, '$."gen_ai.usage.output_tokens"') AS BIGINT) AS output_tokens,
    CAST(json_extract(attributes, '$."gen_ai.usage.cache_read.input_tokens"') AS BIGINT) AS cache_read_tokens,
    CAST(json_extract(attributes, '$."gen_ai.usage.cache_creation.input_tokens"') AS BIGINT) AS cache_write_tokens,
    CAST(json_extract(attributes, '$."gen_ai.request.duration_ms"') AS BIGINT) AS duration_ms
  FROM events
  WHERE json_extract_string(attributes, '$."gen_ai.operation.name"') = 'chat'
),
models AS (
  SELECT
    provider,
    model,
    count(*) AS calls,
    sum(input_tokens) AS input_tokens,
    sum(output_tokens) AS output_tokens,
    sum(cache_read_tokens) AS cache_read_tokens,
    sum(cache_write_tokens) AS cache_write_tokens,
    sum(duration_ms) AS duration_ms
  FROM chat
  GROUP BY provider, model
),
catalog AS (
  SELECT
    p.key AS provider,
    m.key AS model,
    CAST(json_extract(m.value, '$.cost.input') AS DOUBLE) AS price_input,
    CAST(json_extract(m.value, '$.cost.output') AS DOUBLE) AS price_output,
    CAST(json_extract(m.value, '$.cost.cache_read') AS DOUBLE) AS price_cache_read,
    CAST(json_extract(m.value, '$.cost.cache_write') AS DOUBLE) AS price_cache_write
  FROM read_json(getenv('AIOS_CATALOG')) t,
       json_each(t.providers) p,
       json_each(p.value->'models') m
),
model_rows AS (
  SELECT
    'model' AS kind,
    m.provider,
    m.model,
    m.calls,
    m.input_tokens,
    m.output_tokens,
    m.cache_read_tokens,
    m.cache_write_tokens,
    m.duration_ms,
    CASE
      WHEN c.model IS NULL OR c.price_input IS NULL OR c.price_output IS NULL THEN '未知'
      ELSE printf(
        '%.6f',
        coalesce(m.input_tokens, 0) / 1000000.0 * c.price_input
        + coalesce(m.output_tokens, 0) / 1000000.0 * c.price_output
        + coalesce(m.cache_read_tokens, 0) / 1000000.0 * coalesce(c.price_cache_read, 0)
        + coalesce(m.cache_write_tokens, 0) / 1000000.0 * coalesce(c.price_cache_write, 0)
      )
    END AS cost_usd
  FROM models m
  LEFT JOIN catalog c ON c.provider = m.provider AND c.model = m.model
),
tool_rows AS (
  SELECT
    'tool' AS kind,
    NULL AS provider,
    json_extract_string(attributes, '$."gen_ai.tool.name"') AS model,
    count(*) AS calls,
    NULL AS input_tokens,
    NULL AS output_tokens,
    NULL AS cache_read_tokens,
    NULL AS cache_write_tokens,
    sum(CAST(json_extract(attributes, '$."gen_ai.tool.duration_ms"') AS BIGINT)) AS duration_ms,
    '未知' AS cost_usd
  FROM events
  WHERE json_extract_string(attributes, '$."gen_ai.tool.name"') IS NOT NULL
  GROUP BY 3
)
SELECT * FROM model_rows
UNION ALL
SELECT * FROM tool_rows
ORDER BY kind, duration_ms DESC NULLS LAST, calls DESC;
