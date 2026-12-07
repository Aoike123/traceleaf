-- Phase 2 clean-room tables: Global AssetHub, Execution Guardrails,
-- Project Method Bindings archival, and In-Thread Browser Collaboration Sessions.

CREATE TABLE IF NOT EXISTS global_assets (
  id              TEXT PRIMARY KEY NOT NULL,
  category        TEXT NOT NULL CHECK (category IN ('template', 'voice', 'media')),
  pack            TEXT NOT NULL,
  title           TEXT NOT NULL,
  summary         TEXT NOT NULL DEFAULT '',
  source_rel_path TEXT,
  preview_url     TEXT,
  tags_json       TEXT NOT NULL DEFAULT '[]',
  duration_sec    REAL,
  metadata_json   TEXT NOT NULL DEFAULT '{}',
  trashed         INTEGER NOT NULL DEFAULT 0 CHECK (trashed IN (0, 1)),
  created_at_ms   INTEGER NOT NULL,
  updated_at_ms   INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_global_assets_cat ON global_assets(trashed, category, updated_at_ms DESC);

CREATE TABLE IF NOT EXISTS execution_guardrails (
  id                   INTEGER PRIMARY KEY CHECK (id = 1),
  browser_policy       TEXT NOT NULL CHECK (browser_policy IN ('on_demand', 'always', 'off')),
  subagent_policy      TEXT NOT NULL CHECK (subagent_policy IN ('auto', 'always', 'off')),
  timeout_seconds      INTEGER NOT NULL CHECK (timeout_seconds >= 30 AND timeout_seconds <= 7200),
  codex_network_access INTEGER NOT NULL DEFAULT 1 CHECK (codex_network_access IN (0, 1)),
  auto_substitute      INTEGER NOT NULL DEFAULT 1 CHECK (auto_substitute IN (0, 1)),
  execution_baseline   TEXT NOT NULL DEFAULT '',
  updated_at_ms        INTEGER NOT NULL
);

INSERT OR IGNORE INTO execution_guardrails (
  id, browser_policy, subagent_policy, timeout_seconds,
  codex_network_access, auto_substitute, execution_baseline, updated_at_ms
) VALUES (
  1, 'on_demand', 'auto', 600, 1, 1, '',
  CAST(unixepoch('subsec') * 1000 AS INTEGER)
);

CREATE TABLE IF NOT EXISTS archived_sop_methods (
  method_id      TEXT PRIMARY KEY REFERENCES sop_methods(id) ON DELETE CASCADE,
  archived_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS browser_sessions (
  session_id            TEXT PRIMARY KEY NOT NULL,
  thread_id             TEXT NOT NULL UNIQUE REFERENCES threads(id) ON DELETE CASCADE,
  mode                  TEXT NOT NULL CHECK (mode IN ('agent', 'human_takeover', 'paused_handoff')),
  url                   TEXT NOT NULL DEFAULT 'about:blank',
  title                 TEXT NOT NULL DEFAULT '',
  loading               INTEGER NOT NULL DEFAULT 0 CHECK (loading IN (0, 1)),
  visible               INTEGER NOT NULL DEFAULT 0 CHECK (visible IN (0, 1)),
  interactive           INTEGER NOT NULL DEFAULT 0 CHECK (interactive IN (0, 1)),
  handoff_reason        TEXT,
  frame_data_url        TEXT,
  frame_width           INTEGER NOT NULL DEFAULT 1280,
  frame_height          INTEGER NOT NULL DEFAULT 800,
  cursor_json           TEXT,
  pending_approval_json TEXT,
  updated_at_ms         INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_browser_sessions_thread ON browser_sessions(thread_id, updated_at_ms DESC);
