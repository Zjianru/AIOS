-- T131.7 查询 1：按 trace_id 拉整条链（WITH RECURSIVE）。
-- 用法：AIOS_MONITOR_DIR=<数据目录>/monitor AIOS_TRACE_ID=<id> duckdb < trace_chain.sql
-- 直接读 <dir>/*.jsonl*（明文和 .zst 混在一起，compression=auto_detect）。
WITH RECURSIVE events AS (
  SELECT *
  FROM read_json(
    getenv('AIOS_MONITOR_DIR') || '/*.jsonl*',
    format = 'newline_delimited',
    compression = 'auto_detect',
    union_by_name = true
  )
  WHERE json_extract_string(attributes, '$.trace_id') = getenv('AIOS_TRACE_ID')
),
spans AS (
  SELECT
    json_extract_string(attributes, '$.trace_id') AS trace_id,
    json_extract_string(attributes, '$.span_id') AS span_id,
    -- 同一 span 的记录里只有根那条没有父；取非空的那个，避免自造出两条链。
    max(json_extract_string(attributes, '$.parent_span_id')) AS parent_span_id,
    min(time) AS started_at,
    max(time) AS ended_at,
    count(*) AS records
  FROM events
  WHERE json_extract_string(attributes, '$.span_id') IS NOT NULL
  GROUP BY 1, 2
),
chain AS (
  SELECT trace_id, span_id, parent_span_id, started_at, ended_at, records, 0 AS depth
  FROM spans
  WHERE parent_span_id IS NULL
  UNION ALL
  SELECT s.trace_id, s.span_id, s.parent_span_id, s.started_at, s.ended_at, s.records, c.depth + 1
  FROM spans s
  JOIN chain c ON s.parent_span_id = c.span_id
)
SELECT
  c.depth,
  c.span_id,
  c.parent_span_id,
  to_timestamp(c.started_at / 1000.0) AS started,
  c.ended_at - c.started_at AS duration_ms,
  c.records,
  (SELECT string_agg(DISTINCT json_extract_string(e.attributes, '$."event.type"'), ',')
   FROM events e
   WHERE json_extract_string(e.attributes, '$.span_id') = c.span_id) AS event_types,
  (SELECT string_agg(DISTINCT json_extract_string(e.attributes, '$."telemetry.op"'), ',')
   FROM events e
   WHERE json_extract_string(e.attributes, '$.span_id') = c.span_id) AS ops
FROM chain c
ORDER BY c.started_at, c.depth, c.span_id;
