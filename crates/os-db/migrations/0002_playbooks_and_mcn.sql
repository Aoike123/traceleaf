-- All times, including scheduled_for and recorded_at, are Unix milliseconds.
CREATE TABLE IF NOT EXISTS role_profiles (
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

CREATE TABLE IF NOT EXISTS scope_role_bindings (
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

CREATE TABLE IF NOT EXISTS sop_method_versions (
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
CREATE INDEX IF NOT EXISTS idx_sop_methods_studio ON sop_methods(studio_id, title, id);

CREATE TRIGGER IF NOT EXISTS sop_version_no_update BEFORE UPDATE ON sop_method_versions
BEGIN
  SELECT RAISE(ABORT, 'SOP version snapshots are immutable');
END;
CREATE TRIGGER IF NOT EXISTS sop_version_no_delete BEFORE DELETE ON sop_method_versions
BEGIN
  SELECT RAISE(ABORT, 'SOP version snapshots are immutable');
END;
-- SQLite REPLACE can implicitly delete a row without firing DELETE triggers.
CREATE TRIGGER IF NOT EXISTS sop_version_no_replace BEFORE INSERT ON sop_method_versions
WHEN EXISTS (SELECT 1 FROM sop_method_versions WHERE version_id = NEW.version_id
             OR (method_id = NEW.method_id AND version_num = NEW.version_num))
BEGIN
  SELECT RAISE(ABORT, 'SOP version already exists');
END;

-- Legacy writers may still save unversioned SOPs. A versioned head can only
-- advance to a newly inserted snapshot in the publishing transaction.
CREATE TRIGGER IF NOT EXISTS sop_head_no_replace BEFORE INSERT ON sop_methods
WHEN EXISTS (SELECT 1 FROM sop_method_versions WHERE method_id = NEW.id)
BEGIN
  SELECT RAISE(ABORT, 'publish a new SOP version');
END;
CREATE TRIGGER IF NOT EXISTS sop_head_versioned_update BEFORE UPDATE ON sop_methods
WHEN EXISTS (SELECT 1 FROM sop_method_versions WHERE method_id = OLD.id)
 AND (NEW.id != OLD.id OR NEW.version != OLD.version + 1 OR NOT EXISTS (
   SELECT 1 FROM sop_method_versions WHERE method_id = NEW.id
   AND version_num = NEW.version AND definition_json = NEW.method_json))
BEGIN
  SELECT RAISE(ABORT, 'publish a new SOP version');
END;

CREATE TABLE IF NOT EXISTS accounts (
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
CREATE INDEX IF NOT EXISTS idx_accounts_workspace ON accounts(workspace_id, name, account_id);

CREATE TABLE IF NOT EXISTS content_calendar (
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
CREATE INDEX IF NOT EXISTS idx_calendar_account ON content_calendar(account_id, scheduled_for, slot_id);

CREATE TABLE IF NOT EXISTS dept_tickets (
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
CREATE INDEX IF NOT EXISTS idx_dept_tickets_queue ON dept_tickets(target_dept, status, priority DESC, created_at, ticket_id);

CREATE TABLE IF NOT EXISTS scheduled_jobs (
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
CREATE INDEX IF NOT EXISTS idx_scheduled_jobs_due ON scheduled_jobs(next_run_at, job_id) WHERE enabled = 1;

CREATE TABLE IF NOT EXISTS qa_reports (
  report_id   TEXT PRIMARY KEY NOT NULL,
  run_id      TEXT NOT NULL,
  account_id  TEXT REFERENCES accounts(account_id),
  method_id   TEXT REFERENCES sop_methods(id),
  score       REAL NOT NULL,
  verdict     TEXT NOT NULL,
  rubric_json TEXT NOT NULL,
  created_at  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_qa_reports_run ON qa_reports(run_id, created_at, report_id);

CREATE TABLE IF NOT EXISTS publish_metrics (
  metric_id       TEXT PRIMARY KEY NOT NULL,
  account_id      TEXT NOT NULL REFERENCES accounts(account_id),
  content_id      TEXT NOT NULL,
  views           INTEGER NOT NULL CHECK (views >= 0),
  completion_rate REAL,
  ctr             REAL,
  engagement_rate REAL,
  recorded_at     INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_publish_metrics_content ON publish_metrics(account_id, content_id, recorded_at, metric_id);
