-- Wave A Round 1: extensible studios (`employees.view_kind`), thread `employee_id`
-- & `usage_priority_explicit`, nullable `attention_queue.thread_id` (purging synthetic
-- `'ceo'` media-inbox threads), and `config_notices` for deleted ComboHub degradation.

-- 1. Relax `employees.view_kind` from static `('code', 'video')` to any non-empty studio ID.
CREATE TABLE employees_new (
  id             TEXT PRIMARY KEY NOT NULL,
  department_id  TEXT NOT NULL REFERENCES departments(id) ON DELETE CASCADE,
  name           TEXT NOT NULL,
  persona_prompt TEXT NOT NULL DEFAULT '',
  avatar_kind    TEXT NOT NULL DEFAULT 'bot',
  role_id        TEXT NOT NULL,
  method_id      TEXT REFERENCES sop_methods(id) ON DELETE SET NULL,
  combo_hub_id   TEXT REFERENCES combo_hubs(id) ON DELETE SET NULL,
  model_hub_json TEXT NOT NULL DEFAULT '{}',
  workspace_id   TEXT REFERENCES workspaces(id) ON DELETE SET NULL,
  view_kind      TEXT NOT NULL CHECK (length(trim(view_kind)) > 0),
  status         TEXT NOT NULL DEFAULT 'idle' CHECK (status IN ('idle', 'running', 'blocked')),
  sort_order     INTEGER NOT NULL DEFAULT 0,
  created_at_ms  INTEGER NOT NULL,
  updated_at_ms  INTEGER NOT NULL
);

INSERT INTO employees_new (
  id, department_id, name, persona_prompt, avatar_kind, role_id, method_id, combo_hub_id,
  model_hub_json, workspace_id, view_kind, status, sort_order, created_at_ms, updated_at_ms
)
SELECT
  id, department_id, name, persona_prompt, avatar_kind, role_id, method_id, combo_hub_id,
  model_hub_json, workspace_id, view_kind, status, sort_order, created_at_ms, updated_at_ms
FROM employees;

DROP TABLE employees;
ALTER TABLE employees_new RENAME TO employees;
CREATE INDEX IF NOT EXISTS idx_employees_dept ON employees(department_id, sort_order, created_at_ms);

-- 2. Add `threads.employee_id` & `threads.usage_priority_explicit` with unambiguous backfill.
ALTER TABLE threads ADD COLUMN employee_id TEXT REFERENCES employees(id) ON DELETE SET NULL;
ALTER TABLE threads ADD COLUMN usage_priority_explicit INTEGER NOT NULL DEFAULT 0 CHECK (usage_priority_explicit IN (0, 1));
CREATE INDEX IF NOT EXISTS idx_threads_employee ON threads(employee_id, workspace_id, archived, updated_at_ms DESC);

UPDATE threads
SET employee_id = COALESCE(
  (
    SELECT CASE WHEN COUNT(*) = 1 THEN MIN(e.id) ELSE NULL END
    FROM employees e
    WHERE e.view_kind = threads.studio_id
      AND e.workspace_id = threads.workspace_id
      AND e.role_id = threads.role_id
  ),
  CASE
    WHEN NOT EXISTS (
      SELECT 1
      FROM employees e
      WHERE e.view_kind = threads.studio_id
        AND e.workspace_id = threads.workspace_id
        AND e.role_id = threads.role_id
    ) THEN (
      SELECT CASE WHEN COUNT(*) = 1 THEN MIN(e.id) ELSE NULL END
      FROM employees e
      WHERE e.view_kind = threads.studio_id
        AND e.workspace_id IS NULL
        AND e.role_id = threads.role_id
    )
    ELSE NULL
  END
)
WHERE employee_id IS NULL;

UPDATE threads
SET usage_priority_explicit = 1
WHERE usage_priority_explicit = 0
  AND (usage_priority_json <> '{"mode":"matrix"}' OR pinned_pool_id IS NOT NULL);

-- 3. Rebuild `attention_queue` with nullable `thread_id`, migrate synthetic media-inbox
-- alerts to `thread_id = NULL`, purge synthetic `'ceo'` inbox threads, then recreate indexes & triggers.
CREATE TABLE attention_queue_new (
  id             TEXT PRIMARY KEY,
  studio_id      TEXT NOT NULL,
  workspace_id   TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  thread_id      TEXT REFERENCES threads(id) ON DELETE CASCADE,
  kind           TEXT NOT NULL,
  priority       INTEGER NOT NULL DEFAULT 1,
  summary        TEXT NOT NULL,
  payload_json   TEXT NOT NULL,
  status         TEXT NOT NULL,
  created_at_ms  INTEGER NOT NULL,
  resolved_at_ms INTEGER
);

INSERT INTO attention_queue_new (
  id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms, resolved_at_ms
)
SELECT
  a.id,
  a.studio_id,
  a.workspace_id,
  CASE
    WHEN a.thread_id LIKE 'os-pool:media-inbox:%'
      OR EXISTS (
        SELECT 1 FROM threads t
        WHERE t.id = a.thread_id
          AND t.id LIKE 'os-pool:media-inbox:%'
          AND t.role_id = 'ceo'
      )
    THEN NULL
    ELSE a.thread_id
  END,
  a.kind,
  a.priority,
  a.summary,
  a.payload_json,
  a.status,
  a.created_at_ms,
  a.resolved_at_ms
FROM attention_queue a;

DROP TABLE attention_queue;
ALTER TABLE attention_queue_new RENAME TO attention_queue;

DELETE FROM threads WHERE id LIKE 'os-pool:media-inbox:%' AND role_id = 'ceo';

CREATE INDEX idx_attention_pending ON attention_queue(status, priority DESC, created_at_ms);

CREATE INDEX os_pool_open_media_alerts ON attention_queue(kind)
WHERE kind = 'ambiguous_alert' AND status <> 'resolved';

CREATE TRIGGER os_pool_resolve_media_ambiguity AFTER UPDATE OF status ON attention_queue
WHEN OLD.kind = 'ambiguous_alert' AND OLD.status <> 'resolved' AND NEW.status = 'resolved'
BEGIN
  UPDATE telemetry_media_jobs SET status = 'resolved'
  WHERE status = 'ambiguous' AND job_id = json_extract(OLD.payload_json, '$.job_id')
    AND NOT EXISTS (
      SELECT 1 FROM attention_queue a
      WHERE a.kind = 'ambiguous_alert' AND a.status <> 'resolved'
        AND json_extract(a.payload_json, '$.job_id') = telemetry_media_jobs.job_id
    );
END;

CREATE TRIGGER attention_outbox_after_insert AFTER INSERT ON attention_queue
BEGIN
  INSERT INTO attention_outbox(attention_id, created_at_ms)
  VALUES (NEW.id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
END;

CREATE TRIGGER attention_outbox_after_update AFTER UPDATE ON attention_queue
BEGIN
  INSERT INTO attention_outbox(attention_id, created_at_ms)
  VALUES (NEW.id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
END;

-- 4. Persist missing ComboHub degradation notices across FK ON DELETE SET NULL cascades.
CREATE TABLE IF NOT EXISTS config_notices (
  scope_kind           TEXT NOT NULL CHECK (scope_kind IN ('thread', 'employee')),
  scope_id             TEXT NOT NULL,
  missing_combo_hub_id TEXT NOT NULL,
  updated_at_ms        INTEGER NOT NULL,
  PRIMARY KEY (scope_kind, scope_id)
);
