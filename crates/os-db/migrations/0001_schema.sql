CREATE TABLE workspaces (
  id              TEXT PRIMARY KEY,
  studio_id       TEXT NOT NULL,
  root_path       TEXT NOT NULL UNIQUE,
  display_name    TEXT NOT NULL,
  fingerprint     TEXT,
  created_at_ms   INTEGER NOT NULL,
  last_opened_ms  INTEGER NOT NULL
);

CREATE TABLE threads (
  id               TEXT PRIMARY KEY,
  workspace_id     TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  studio_id        TEXT NOT NULL,
  parent_thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
  role_id          TEXT NOT NULL,
  title            TEXT NOT NULL,
  active_leaf_id   TEXT,
  track_json       TEXT NOT NULL,
  ext_session_id   TEXT,
  isolation_ref    TEXT,
  status           TEXT NOT NULL,
  archived         INTEGER NOT NULL DEFAULT 0,
  created_at_ms    INTEGER NOT NULL,
  updated_at_ms    INTEGER NOT NULL
);
CREATE INDEX idx_threads_ws ON threads(workspace_id, archived, updated_at_ms DESC);

CREATE TABLE thread_nodes (
  id              TEXT PRIMARY KEY,
  thread_id       TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
  parent_node_id  TEXT REFERENCES thread_nodes(id) ON DELETE SET NULL,
  turn_seq        INTEGER NOT NULL,
  kind            TEXT NOT NULL,
  payload_json    TEXT NOT NULL,
  created_at_ms   INTEGER NOT NULL
);
CREATE INDEX idx_thread_nodes_tree ON thread_nodes(thread_id, parent_node_id, created_at_ms);

CREATE TABLE pool_endpoints (
  id                 TEXT PRIMARY KEY,
  pool_id            TEXT NOT NULL,
  kind               TEXT NOT NULL,
  protocol           TEXT NOT NULL,
  base_url           TEXT,
  credential_ref     TEXT NOT NULL,
  config_json        TEXT NOT NULL DEFAULT '{}',
  weight             INTEGER NOT NULL DEFAULT 100,
  max_concurrency    INTEGER NOT NULL DEFAULT 4,
  enabled            INTEGER NOT NULL DEFAULT 1,
  cooldown_until_ms  INTEGER,
  cooldown_reason    TEXT,
  auth_invalid_at_ms INTEGER,
  created_at_ms      INTEGER NOT NULL,
  updated_at_ms      INTEGER NOT NULL
);
CREATE INDEX idx_pool_endpoints_pool ON pool_endpoints(pool_id, enabled);

CREATE TABLE role_routes (
  role_id             TEXT NOT NULL,
  studio_id           TEXT NOT NULL,
  primary_track_json  TEXT NOT NULL,
  fallback_chain_json TEXT NOT NULL DEFAULT '[]',
  updated_at_ms       INTEGER NOT NULL,
  PRIMARY KEY (role_id, studio_id)
);

CREATE TABLE telemetry_llm_calls (
  id                 TEXT PRIMARY KEY,
  dedupe_key         TEXT NOT NULL UNIQUE,
  workspace_id       TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  studio_id          TEXT NOT NULL,
  thread_id          TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
  parent_thread_id   TEXT,
  deliverable_id     TEXT,
  workflow_phase     TEXT,
  purpose            TEXT NOT NULL,
  track_kind         TEXT NOT NULL,
  pool_id            TEXT NOT NULL,
  endpoint_id        TEXT NOT NULL,
  model              TEXT NOT NULL,
  input_tokens       INTEGER NOT NULL,
  cache_read_tokens  INTEGER NOT NULL DEFAULT 0,
  cache_write_tokens INTEGER NOT NULL DEFAULT 0,
  output_tokens      INTEGER NOT NULL,
  reasoning_tokens   INTEGER NOT NULL DEFAULT 0,
  ttft_ms            INTEGER,
  stream_duration_ms INTEGER,
  stream_tok_per_sec REAL,
  context_json       TEXT,
  cost_usd           REAL,
  cost_source        TEXT NOT NULL,
  created_at_ms      INTEGER NOT NULL
);
CREATE INDEX idx_tel_llm_time ON telemetry_llm_calls(created_at_ms);
CREATE INDEX idx_tel_llm_attr ON telemetry_llm_calls(studio_id, workspace_id, deliverable_id);

CREATE TABLE telemetry_media_jobs (
  job_id          TEXT PRIMARY KEY,
  workspace_id    TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  studio_id       TEXT NOT NULL,
  thread_id       TEXT REFERENCES threads(id) ON DELETE SET NULL,
  deliverable_id  TEXT,
  node_id         TEXT,
  pack            TEXT NOT NULL,
  operation       TEXT NOT NULL,
  pool_id         TEXT NOT NULL,
  endpoint_id     TEXT NOT NULL,
  driver_id       TEXT NOT NULL,
  model           TEXT,
  status          TEXT NOT NULL,
  duration_ms     INTEGER,
  cost_usd        REAL,
  output_rel_path TEXT,
  created_at_ms   INTEGER NOT NULL,
  finished_at_ms  INTEGER
);
CREATE INDEX idx_tel_media_attr ON telemetry_media_jobs(studio_id, workspace_id, deliverable_id);

CREATE TABLE quota_cycles (
  id                     TEXT PRIMARY KEY,
  pool_id                TEXT NOT NULL,
  endpoint_id            TEXT NOT NULL,
  window_kind            TEXT NOT NULL,
  cycle_start_ms         INTEGER,
  resets_at_ms           INTEGER NOT NULL,
  ended_at_ms            INTEGER,
  peak_used_fraction     REAL NOT NULL DEFAULT 0,
  external_used_fraction REAL NOT NULL DEFAULT 0,
  implied_value_usd      REAL,
  calibration_json       TEXT,
  frozen                 INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_quota_cycles_ep ON quota_cycles(endpoint_id, window_kind, resets_at_ms DESC);

CREATE TABLE quota_observations (
  id             INTEGER PRIMARY KEY AUTOINCREMENT,
  cycle_id       TEXT NOT NULL REFERENCES quota_cycles(id) ON DELETE CASCADE,
  observed_at_ms INTEGER NOT NULL,
  used_fraction  REAL NOT NULL,
  is_saturated   INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX ux_quota_observations_cycle_time ON quota_observations(cycle_id, observed_at_ms);

CREATE TABLE resource_leases (
  lease_key       TEXT PRIMARY KEY,
  holder_thread   TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
  studio_id       TEXT NOT NULL,
  acquired_at_ms  INTEGER NOT NULL,
  heartbeat_at_ms INTEGER NOT NULL,
  expires_at_ms   INTEGER NOT NULL
);

CREATE TABLE attention_queue (
  id             TEXT PRIMARY KEY,
  studio_id      TEXT NOT NULL,
  workspace_id   TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  thread_id      TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
  kind           TEXT NOT NULL,
  priority       INTEGER NOT NULL DEFAULT 1,
  summary        TEXT NOT NULL,
  payload_json   TEXT NOT NULL,
  status         TEXT NOT NULL,
  created_at_ms  INTEGER NOT NULL,
  resolved_at_ms INTEGER
);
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

CREATE TABLE attention_outbox (
  seq           INTEGER PRIMARY KEY AUTOINCREMENT,
  attention_id  TEXT NOT NULL,
  created_at_ms INTEGER NOT NULL
);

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

CREATE TABLE workflows (
  workspace_id     TEXT PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
  studio_id        TEXT NOT NULL,
  method_id        TEXT,
  method_version   INTEGER,
  active_phase     TEXT,
  high_water_phase TEXT,
  state_json       TEXT NOT NULL,
  updated_at_ms    INTEGER NOT NULL
);

CREATE TABLE sop_methods (
  id            TEXT PRIMARY KEY,
  studio_id     TEXT NOT NULL,
  title         TEXT NOT NULL,
  version       INTEGER NOT NULL DEFAULT 1,
  method_json   TEXT NOT NULL,
  gates_json    TEXT NOT NULL,
  updated_at_ms INTEGER NOT NULL
);

-- All times, including scheduled_for and recorded_at, are Unix milliseconds.
CREATE TABLE role_profiles (
  profile_id       TEXT PRIMARY KEY NOT NULL,
  role_id          TEXT NOT NULL,
  tier             TEXT NOT NULL COLLATE NOCASE,
  name             TEXT NOT NULL,
  pool_endpoint_id TEXT REFERENCES pool_endpoints(id) ON DELETE SET NULL,
  model            TEXT,
  reasoning_effort TEXT,
  daily_token_cap  INTEGER CHECK (daily_token_cap >= 0),
  created_at       INTEGER NOT NULL,
  updated_at       INTEGER NOT NULL,
  UNIQUE(role_id, tier),
  UNIQUE(profile_id, role_id)
);

CREATE TABLE scope_role_bindings (
  binding_id    TEXT PRIMARY KEY NOT NULL,
  scope_type    TEXT NOT NULL,
  scope_id      TEXT NOT NULL,
  role_id       TEXT NOT NULL,
  profile_id    TEXT,
  override_json TEXT NOT NULL DEFAULT '{}',
  priority      INTEGER NOT NULL DEFAULT 0,
  created_at    INTEGER NOT NULL,
  updated_at    INTEGER NOT NULL,
  UNIQUE(scope_type, scope_id, role_id),
  FOREIGN KEY(profile_id, role_id) REFERENCES role_profiles(profile_id, role_id)
);

CREATE TABLE sop_method_versions (
  version_id      TEXT PRIMARY KEY NOT NULL,
  method_id       TEXT NOT NULL REFERENCES sop_methods(id),
  version_num     INTEGER NOT NULL CHECK (version_num >= 1),
  definition_json TEXT NOT NULL,
  changelog       TEXT NOT NULL,
  canary_state    TEXT NOT NULL,
  created_by      TEXT NOT NULL,
  created_at      INTEGER NOT NULL,
  UNIQUE(method_id, version_num)
);
CREATE INDEX idx_sop_methods_studio ON sop_methods(studio_id, title, id);

CREATE TRIGGER sop_version_no_update BEFORE UPDATE ON sop_method_versions
BEGIN
  SELECT RAISE(ABORT, 'SOP version snapshots are immutable');
END;
CREATE TRIGGER sop_version_no_delete BEFORE DELETE ON sop_method_versions
BEGIN
  SELECT RAISE(ABORT, 'SOP version snapshots are immutable');
END;
-- SQLite REPLACE can implicitly delete a row without firing DELETE triggers.
CREATE TRIGGER sop_version_no_replace BEFORE INSERT ON sop_method_versions
WHEN EXISTS (SELECT 1 FROM sop_method_versions WHERE version_id = NEW.version_id
             OR (method_id = NEW.method_id AND version_num = NEW.version_num))
BEGIN
  SELECT RAISE(ABORT, 'SOP version already exists');
END;

-- A versioned head cannot be replaced by an INSERT.
CREATE TRIGGER sop_head_no_replace BEFORE INSERT ON sop_methods
WHEN EXISTS (SELECT 1 FROM sop_method_versions WHERE method_id = NEW.id)
BEGIN
  SELECT RAISE(ABORT, 'publish a new SOP version');
END;
-- A publication can advance past immutable canary snapshots.
CREATE TRIGGER sop_head_versioned_update BEFORE UPDATE ON sop_methods
WHEN EXISTS (SELECT 1 FROM sop_method_versions WHERE method_id = OLD.id)
 AND (NEW.id != OLD.id OR NEW.version <= OLD.version
      OR NEW.version != (SELECT max(version_num) FROM sop_method_versions WHERE method_id = OLD.id)
      OR NOT EXISTS (
   SELECT 1 FROM sop_method_versions WHERE method_id = NEW.id
   AND version_num = NEW.version AND canary_state = 'active' AND definition_json = NEW.method_json))
BEGIN
  SELECT RAISE(ABORT, 'publish a new SOP version');
END;

CREATE TABLE accounts (
  account_id         TEXT PRIMARY KEY NOT NULL,
  name               TEXT NOT NULL,
  platform           TEXT NOT NULL,
  workspace_id       TEXT REFERENCES workspaces(id) ON DELETE SET NULL,
  profile_tier       TEXT COLLATE NOCASE,
  daily_budget_usd   REAL NOT NULL CHECK (daily_budget_usd BETWEEN 0 AND 1.7976931348623157e308),
  monthly_budget_usd REAL NOT NULL CHECK (monthly_budget_usd BETWEEN 0 AND 1.7976931348623157e308),
  spent_today_usd    REAL NOT NULL DEFAULT 0 CHECK (spent_today_usd BETWEEN 0 AND 1.7976931348623157e308),
  spent_month_usd    REAL NOT NULL DEFAULT 0 CHECK (spent_month_usd BETWEEN 0 AND 1.7976931348623157e308),
  circuit_broken     INTEGER NOT NULL DEFAULT 0 CHECK (circuit_broken IN (0,1)),
  circuit_reason     TEXT,
  status             TEXT NOT NULL DEFAULT 'active',
  created_at         INTEGER NOT NULL,
  updated_at         INTEGER NOT NULL
);
CREATE INDEX idx_accounts_workspace ON accounts(workspace_id, name, account_id);

CREATE TABLE content_calendar (
  slot_id       TEXT PRIMARY KEY NOT NULL,
  account_id    TEXT NOT NULL REFERENCES accounts(account_id),
  method_id     TEXT REFERENCES sop_methods(id),
  title         TEXT NOT NULL,
  scheduled_for INTEGER NOT NULL,
  status        TEXT NOT NULL,
  thread_id     TEXT REFERENCES threads(id) ON DELETE SET NULL,
  created_at    INTEGER NOT NULL,
  updated_at    INTEGER NOT NULL
);
CREATE INDEX idx_calendar_account ON content_calendar(account_id, scheduled_for, slot_id);

CREATE TABLE dept_tickets (
  ticket_id          TEXT PRIMARY KEY NOT NULL,
  source_dept        TEXT NOT NULL,
  target_dept        TEXT NOT NULL,
  account_id         TEXT REFERENCES accounts(account_id),
  title              TEXT NOT NULL,
  payload_json       TEXT NOT NULL DEFAULT '{}',
  priority           INTEGER NOT NULL DEFAULT 0,
  status             TEXT NOT NULL,
  assigned_thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
  created_at         INTEGER NOT NULL,
  updated_at         INTEGER NOT NULL
);
CREATE INDEX idx_dept_tickets_queue ON dept_tickets(target_dept, status, priority DESC, created_at, ticket_id);

CREATE TABLE scheduled_jobs (
  job_id      TEXT PRIMARY KEY NOT NULL,
  name        TEXT NOT NULL,
  dept        TEXT NOT NULL,
  cron_expr   TEXT NOT NULL,
  method_id   TEXT REFERENCES sop_methods(id),
  account_id  TEXT REFERENCES accounts(account_id),
  enabled     INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1)),
  last_run_at INTEGER,
  next_run_at INTEGER,
  created_at  INTEGER NOT NULL
);
CREATE INDEX idx_scheduled_jobs_due ON scheduled_jobs(next_run_at, job_id) WHERE enabled = 1;

CREATE TABLE qa_reports (
  report_id   TEXT PRIMARY KEY NOT NULL,
  run_id      TEXT NOT NULL,
  account_id  TEXT REFERENCES accounts(account_id),
  method_id   TEXT REFERENCES sop_methods(id),
  score       REAL NOT NULL,
  verdict     TEXT NOT NULL,
  rubric_json TEXT NOT NULL,
  created_at  INTEGER NOT NULL
);
CREATE INDEX idx_qa_reports_run ON qa_reports(run_id, created_at, report_id);

CREATE TABLE publish_metrics (
  metric_id       TEXT PRIMARY KEY NOT NULL,
  account_id      TEXT NOT NULL REFERENCES accounts(account_id),
  content_id      TEXT NOT NULL,
  views           INTEGER NOT NULL CHECK (views >= 0),
  completion_rate REAL,
  ctr             REAL,
  engagement_rate REAL,
  recorded_at     INTEGER NOT NULL
);
CREATE INDEX idx_publish_metrics_content ON publish_metrics(account_id, content_id, recorded_at, metric_id);

CREATE TABLE playbook_runs (
  id                TEXT PRIMARY KEY NOT NULL,
  workspace_id      TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  method_id         TEXT NOT NULL REFERENCES sop_methods(id),
  version           INTEGER NOT NULL CHECK (version >= 1),
  step_id           TEXT NOT NULL,
  worktree_id       TEXT,
  instruction       TEXT,
  scope_json        TEXT,
  run_override_json TEXT
);

CREATE INDEX idx_playbook_runs_method_version ON playbook_runs(method_id, version);

-- Count a launched trial once even after it supplies measured QA evidence.
CREATE VIEW playbook_trial_runs AS
SELECT method_id, version, id AS run_id FROM playbook_runs
UNION
SELECT method_id, json_extract(rubric_json, '$.method_version'), run_id FROM qa_reports
WHERE json_extract(rubric_json, '$.metrics.is_new_method_trial') = 1;
