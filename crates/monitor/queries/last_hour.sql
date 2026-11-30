-- T131.7 查询 2：近一小时的事件。
-- 用法：AIOS_MONITOR_DIR=<数据目录>/monitor duckdb < last_hour.sql
WITH events AS (
  SELECT *
  FROM read_json(
    getenv('AIOS_MONITOR_DIR') || '/*.jsonl*',
    format = 'newline_delimited',
    compression = 'auto_detect',
    union_by_name = true
  )
)
SELECT
  to_timestamp(time / 1000.0) AS at,
  channel,
  severity,
  json_extract_string(attributes, '$."session.id"') AS session_id,
  json_extract_string(attributes, '$."event.type"') AS event_type,
  json_extract_string(attributes, '$."telemetry.op"') AS op,
  json_extract_string(attributes, '$."gen_ai.tool.name"') AS tool,
  json_extract_string(attributes, '$.trace_id') AS trace_id,
  json_extract_string(attributes, '$.span_id') AS span_id
FROM events
WHERE time >= epoch_ms(current_timestamp - INTERVAL 1 HOUR)
ORDER BY time DESC
LIMIT 200;
