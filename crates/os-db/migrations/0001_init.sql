-- Meridian Personal Super-Agent Company OS - Core WAL Schema (v1.0)
-- Note: Connection pool enables `PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;`

-- 1. Workspaces & Studio Bindings (user project folders remain 100% pure, zero hidden dirs)
CREATE TABLE IF NOT EXISTS workspaces (
  id              TEXT PRIMARY KEY,
  studio_id       TEXT NOT NULL,
  root_path       TEXT NOT NULL UNIQUE,
  display_name    TEXT NOT NULL,
  fingerprint     TEXT,
  created_at_ms   INTEGER NOT NULL,
  last_opened_ms  INTEGER NOT NULL
);

-- 2. Threads (supports parent/child subagent hierarchy and studio isolation refs)
CREATE TABLE IF NOT EXISTS threads (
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
CREATE INDEX IF NOT EXISTS idx_threads_ws ON threads(workspace_id, archived, updated_at_ms DESC);

-- 3. pi-style Branchable Thread Nodes (canonical transcript tree for cross-track handoff & fork)
CREATE TABLE IF NOT EXISTS thread_nodes (
  id              TEXT PRIMARY KEY,
  thread_id       TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
  parent_node_id  TEXT REFERENCES thread_nodes(id) ON DELETE SET NULL,
  turn_seq        INTEGER NOT NULL,
  kind            TEXT NOT NULL,
  payload_json    TEXT NOT NULL,
  created_at_ms   INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_thread_nodes_tree ON thread_nodes(thread_id, parent_node_id, created_at_ms);

-- 4. Traffic Pool Endpoints (API sticky endpoints, CLI OAuth account homes, Media drivers)
CREATE TABLE IF NOT EXISTS pool_endpoints (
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
CREATE INDEX IF NOT EXISTS idx_pool_endpoints_pool ON pool_endpoints(pool_id, enabled);

-- 5. Role / Studio Routing & Fallback Chains
CREATE TABLE IF NOT EXISTS role_routes (
  role_id             TEXT NOT NULL,
  studio_id           TEXT NOT NULL,
  primary_track_json  TEXT NOT NULL,
  fallback_chain_json TEXT NOT NULL DEFAULT '[]',
  updated_at_ms       INTEGER NOT NULL,
  PRIMARY KEY (role_id, studio_id)
);

-- 6. Self-Contained CFO LLM Telemetry Ledger (deduped by response_id or thread:turn:step)
CREATE TABLE IF NOT EXISTS telemetry_llm_calls (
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
CREATE INDEX IF NOT EXISTS idx_tel_llm_time ON telemetry_llm_calls(created_at_ms);
CREATE INDEX IF NOT EXISTS idx_tel_llm_attr ON telemetry_llm_calls(studio_id, workspace_id, deliverable_id);

-- 7. Video / Media Generation & Export Job Telemetry Ledger
CREATE TABLE IF NOT EXISTS telemetry_media_jobs (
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
CREATE INDEX IF NOT EXISTS idx_tel_media_attr ON telemetry_media_jobs(studio_id, workspace_id, deliverable_id);

-- 8. Subscription Pool Quota Cycles (supports agy-lens Ridge WLS + LOOCV calibration)
CREATE TABLE IF NOT EXISTS quota_cycles (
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
CREATE INDEX IF NOT EXISTS idx_quota_cycles_ep ON quota_cycles(endpoint_id, window_kind, resets_at_ms DESC);

-- 9. Quota Cycle Intra-Window Observations
CREATE TABLE IF NOT EXISTS quota_observations (
  id             INTEGER PRIMARY KEY AUTOINCREMENT,
  cycle_id       TEXT NOT NULL REFERENCES quota_cycles(id) ON DELETE CASCADE,
  observed_at_ms INTEGER NOT NULL,
  used_fraction  REAL NOT NULL,
  is_saturated   INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_quota_obs_cycle ON quota_observations(cycle_id, observed_at_ms);

-- 10. Generic Concurrency Resource Leases (10s heartbeat / 30s TTL)
CREATE TABLE IF NOT EXISTS resource_leases (
  lease_key       TEXT PRIMARY KEY,
  holder_thread   TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
  studio_id       TEXT NOT NULL,
  acquired_at_ms  INTEGER NOT NULL,
  heartbeat_at_ms INTEGER NOT NULL,
  expires_at_ms   INTEGER NOT NULL
);

-- 11. CEO Attention Queue (Pending approvals, ask_user, phase gates, ambiguous/conflict alerts)
CREATE TABLE IF NOT EXISTS attention_queue (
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
CREATE INDEX IF NOT EXISTS idx_attention_pending ON attention_queue(status, priority DESC, created_at_ms);

-- 12. Studio Workflows & SOP Methods (program-only gates.json + distilled methods)
CREATE TABLE IF NOT EXISTS workflows (
  workspace_id     TEXT PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
  studio_id        TEXT NOT NULL,
  method_id        TEXT,
  active_phase     TEXT,
  high_water_phase TEXT,
  state_json       TEXT NOT NULL,
  updated_at_ms    INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sop_methods (
  id            TEXT PRIMARY KEY,
  studio_id     TEXT NOT NULL,
  title         TEXT NOT NULL,
  version       INTEGER NOT NULL DEFAULT 1,
  method_json   TEXT NOT NULL,
  gates_json    TEXT NOT NULL,
  updated_at_ms INTEGER NOT NULL
);
