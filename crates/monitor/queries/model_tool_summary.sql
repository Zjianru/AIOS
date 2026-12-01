-- SQL 查询 3：按模型和工具汇总耗时与花费。
-- 用法：AIOS_MONITOR_DIR=<数据目录>/monitor duckdb < model_tool_summary.sql
-- T131.1：花费只由内核（统计时按用户单价/目录价）算好，记录带 aios.cost.usd；
-- 这里只求和。未知（没有字段/没价）写「未知」，不补 0。工具行没有价格。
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
    -- OTel：input_tokens 是输入合计，含缓存读/写；缓存两项照旧分列。
    CAST(json_extract(attributes, '$."gen_ai.usage.input_tokens"') AS BIGINT) AS input_tokens,
    CAST(json_extract(attributes, '$."gen_ai.usage.output_tokens"') AS BIGINT) AS output_tokens,
    CAST(json_extract(attributes, '$."gen_ai.usage.cache_read.input_tokens"') AS BIGINT) AS cache_read_tokens,
    CAST(json_extract(attributes, '$."gen_ai.usage.cache_creation.input_tokens"') AS BIGINT) AS cache_write_tokens,
    CAST(json_extract(attributes, '$."aios.request.duration_ms"') AS BIGINT) AS duration_ms,
    CAST(json_extract(attributes, '$."aios.cost.usd"') AS DOUBLE) AS cost_usd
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
    sum(duration_ms) AS duration_ms,
    sum(cost_usd) AS cost_usd
  FROM chat
  GROUP BY provider, model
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
      WHEN m.cost_usd IS NULL THEN '未知'
      ELSE printf('%.6f', m.cost_usd)
    END AS cost_usd
  FROM models m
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
