-- Phase 2A dynamic organization schema: departments, employees (bots),
-- N:M playbooks <-> combo_hubs, and thread-level Hub/UsagePriority overrides.

CREATE TABLE IF NOT EXISTS departments (
  id            TEXT PRIMARY KEY NOT NULL,
  name          TEXT NOT NULL,
  description   TEXT NOT NULL DEFAULT '',
  sort_order    INTEGER NOT NULL DEFAULT 0,
  created_at_ms INTEGER NOT NULL,
  updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS combo_hubs (
  id                    TEXT PRIMARY KEY NOT NULL,
  name                  TEXT NOT NULL,
  description           TEXT NOT NULL DEFAULT '',
  primary_track_json    TEXT NOT NULL DEFAULT 'null',
  step_assignments_json TEXT NOT NULL DEFAULT '[]',
  param_priority        TEXT NOT NULL DEFAULT 'role' CHECK (param_priority IN ('panel', 'role', 'call')),
  is_builtin            INTEGER NOT NULL DEFAULT 0 CHECK (is_builtin IN (0, 1)),
  created_at_ms         INTEGER NOT NULL,
  updated_at_ms         INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS method_combo_bindings (
  method_id      TEXT NOT NULL REFERENCES sop_methods(id) ON DELETE CASCADE,
  combo_hub_id   TEXT NOT NULL REFERENCES combo_hubs(id) ON DELETE CASCADE,
  is_recommended INTEGER NOT NULL DEFAULT 1 CHECK (is_recommended IN (0, 1)),
  sort_order     INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (method_id, combo_hub_id)
);

CREATE TABLE IF NOT EXISTS employees (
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
  view_kind      TEXT NOT NULL CHECK (view_kind IN ('code', 'video')),
  status         TEXT NOT NULL DEFAULT 'idle' CHECK (status IN ('idle', 'running', 'blocked')),
  sort_order     INTEGER NOT NULL DEFAULT 0,
  created_at_ms  INTEGER NOT NULL,
  updated_at_ms  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_employees_dept ON employees(department_id, sort_order, created_at_ms);

ALTER TABLE threads ADD COLUMN combo_hub_id TEXT REFERENCES combo_hubs(id) ON DELETE SET NULL;
ALTER TABLE threads ADD COLUMN usage_priority_json TEXT NOT NULL DEFAULT '{"mode":"matrix"}';
ALTER TABLE threads ADD COLUMN pinned_pool_id TEXT;

-- Seed canonical role profiles for initial dynamic employee controller roles.
WITH roles(id) AS (VALUES ('rust_architect'), ('video_director'), ('voice_actor')),
     tiers(id, label, model, effort, cap) AS (
       VALUES ('flagship', 'Flagship', 'gpt-5.4', 'high', 1000000),
              ('balanced', 'Balanced', 'gpt-5.4-mini', 'medium', 250000),
              ('budget', 'Budget', 'gpt-5.4-mini', 'low', 50000)
     )
INSERT INTO role_profiles(profile_id, role_id, tier, name, model, reasoning_effort,
                          daily_token_cap, created_at, updated_at)
SELECT roles.id || ':' || tiers.id, roles.id, tiers.id, roles.id || ' / ' || label,
       model, effort, cap, CAST(unixepoch('subsec') * 1000 AS INTEGER),
       CAST(unixepoch('subsec') * 1000 AS INTEGER)
FROM roles CROSS JOIN tiers WHERE true ON CONFLICT DO NOTHING;

-- Seed built-in model/role combination hubs idempotently.
INSERT OR IGNORE INTO combo_hubs (
  id, name, description, primary_track_json, step_assignments_json, param_priority, is_builtin, created_at_ms, updated_at_ms
) VALUES
(
  'hub_code_adaptive',
  '研发自适应轮转矩阵',
  '主控优先采用多引擎自适应轮转，设计/实现/审阅按岗位弹性分配',
  '{"track":"adaptive","pool_chain":["pool_codex_oauth","pool_api_sticky"],"model":null,"reasoning_effort":"high"}',
  '[{"role_id":"rust_architect","label":"架构主控","primary_pool_id":"pool_codex_oauth","fallback_pool_ids":["pool_api_sticky"],"reasoning_effort":"high","tier":"flagship","exclusive_group":"code_primary","priority":100,"auto_substitute":true,"preferred_patterns":["gpt-5","codex","claude"],"lock_model":false},{"role_id":"coder","label":"实现工程师","primary_pool_id":"pool_codex_oauth","fallback_pool_ids":["pool_api_sticky"],"reasoning_effort":"medium","tier":"balanced","exclusive_group":"code_worker","priority":80,"auto_substitute":true,"preferred_patterns":["gpt-5","codex","deepseek"],"lock_model":false},{"role_id":"reviewer","label":"代码审阅","primary_pool_id":"pool_api_sticky","fallback_pool_ids":["pool_codex_oauth"],"reasoning_effort":"high","tier":"flagship","exclusive_group":"code_review","priority":90,"auto_substitute":true,"preferred_patterns":["claude","gpt-5"],"lock_model":false}]',
  'role',
  1,
  CAST(unixepoch('subsec') * 1000 AS INTEGER),
  CAST(unixepoch('subsec') * 1000 AS INTEGER)
),
(
  'hub_video_director',
  '视频导演协同矩阵',
  '统筹脚本分镜、生图/生视频与成片 QA 的多引擎组合',
  '{"track":"adaptive","pool_chain":["pool_api_sticky","pool_codex_oauth"],"model":null,"reasoning_effort":"medium"}',
  '[{"role_id":"video_director","label":"导演主控","primary_pool_id":"pool_api_sticky","fallback_pool_ids":["pool_codex_oauth"],"reasoning_effort":"medium","tier":"flagship","exclusive_group":"video_primary","priority":100,"auto_substitute":true,"preferred_patterns":["gpt-5","claude","gemini"],"lock_model":false},{"role_id":"writer","label":"分镜编剧","primary_pool_id":"pool_api_sticky","fallback_pool_ids":[],"reasoning_effort":"medium","tier":"balanced","exclusive_group":"video_script","priority":70,"auto_substitute":true,"preferred_patterns":["claude","gpt-5"],"lock_model":false},{"role_id":"media_producer","label":"视觉制作","primary_pool_id":"pool_media_image","fallback_pool_ids":["pool_media_video"],"tier":"balanced","exclusive_group":"video_media","priority":75,"auto_substitute":true,"preferred_patterns":[],"lock_model":false},{"role_id":"qa_auditor","label":"成片质检","primary_pool_id":"pool_api_sticky","fallback_pool_ids":[],"reasoning_effort":"medium","tier":"balanced","exclusive_group":"video_qa","priority":60,"auto_substitute":true,"preferred_patterns":["gemini","gpt-5"],"lock_model":false}]',
  'role',
  1,
  CAST(unixepoch('subsec') * 1000 AS INTEGER),
  CAST(unixepoch('subsec') * 1000 AS INTEGER)
),
(
  'hub_voice_studio',
  '配音工作室矩阵',
  '聚焦逐句旁白合成、音色绑定与节奏校对',
  '{"track":"adaptive","pool_chain":["pool_api_sticky","pool_media_tts"],"model":null,"reasoning_effort":"low"}',
  '[{"role_id":"voice_actor","label":"配音导演","primary_pool_id":"pool_api_sticky","fallback_pool_ids":["pool_codex_oauth"],"reasoning_effort":"low","tier":"balanced","exclusive_group":"voice_primary","priority":90,"auto_substitute":true,"preferred_patterns":["gpt-5","gemini"],"lock_model":false},{"role_id":"media_producer","label":"TTS 合成通道","primary_pool_id":"pool_media_tts","fallback_pool_ids":[],"tier":"balanced","exclusive_group":"voice_tts","priority":100,"auto_substitute":false,"preferred_patterns":[],"lock_model":false}]',
  'role',
  1,
  CAST(unixepoch('subsec') * 1000 AS INTEGER),
  CAST(unixepoch('subsec') * 1000 AS INTEGER)
);

-- Link built-in playbooks and built-in combo hubs (only when the seeded SOP exists).
INSERT OR IGNORE INTO method_combo_bindings (method_id, combo_hub_id, is_recommended, sort_order)
SELECT id, 'hub_code_adaptive', 1, 0 FROM sop_methods WHERE id = 'code-crud-feature-v1';

INSERT OR IGNORE INTO method_combo_bindings (method_id, combo_hub_id, is_recommended, sort_order)
SELECT id, 'hub_video_director', 1, 0 FROM sop_methods WHERE id = 'mcn-short-video-v1';

INSERT OR IGNORE INTO method_combo_bindings (method_id, combo_hub_id, is_recommended, sort_order)
SELECT id, 'hub_voice_studio', 0, 1 FROM sop_methods WHERE id = 'mcn-short-video-v1';

-- Seed equal departments (no privileged ceo department).
INSERT OR IGNORE INTO departments (id, name, description, sort_order, created_at_ms, updated_at_ms)
VALUES
  ('dept_engineering', '工程研发部', '代码架构、Worktree 并行开发与 Diff 审查', 0, CAST(unixepoch('subsec') * 1000 AS INTEGER), CAST(unixepoch('subsec') * 1000 AS INTEGER)),
  ('dept_media', '视听内容部', '短片导演编排、多模态生成与逐句配音制作', 1, CAST(unixepoch('subsec') * 1000 AS INTEGER), CAST(unixepoch('subsec') * 1000 AS INTEGER));

-- Seed initial equal employees referencing existing built-in methods/hubs.
INSERT OR IGNORE INTO employees (
  id, department_id, name, persona_prompt, avatar_kind, role_id, method_id, combo_hub_id,
  model_hub_json, workspace_id, view_kind, status, sort_order, created_at_ms, updated_at_ms
) VALUES
(
  'emp_rust_architect',
  'dept_engineering',
  'Rust 架构师',
  '负责核心架构设计、并发与存储模块实现及跨模块质量把关。',
  'code',
  'rust_architect',
  (SELECT id FROM sop_methods WHERE id = 'code-crud-feature-v1'),
  'hub_code_adaptive',
  '{}',
  NULL,
  'code',
  'idle',
  0,
  CAST(unixepoch('subsec') * 1000 AS INTEGER),
  CAST(unixepoch('subsec') * 1000 AS INTEGER)
),
(
  'emp_video_director',
  'dept_media',
  '视频导演',
  '负责短片分镜策划、画布编排、画面生成与成片质检。',
  'video',
  'video_director',
  (SELECT id FROM sop_methods WHERE id = 'mcn-short-video-v1'),
  'hub_video_director',
  '{}',
  NULL,
  'video',
  'idle',
  0,
  CAST(unixepoch('subsec') * 1000 AS INTEGER),
  CAST(unixepoch('subsec') * 1000 AS INTEGER)
),
(
  'emp_voice_actor',
  'dept_media',
  '配音演员',
  '负责逐句配音脚本润色、音色匹配与高质量语音合成。',
  'voice',
  'voice_actor',
  (SELECT id FROM sop_methods WHERE id = 'mcn-short-video-v1'),
  'hub_voice_studio',
  '{}',
  NULL,
  'video',
  'idle',
  1,
  CAST(unixepoch('subsec') * 1000 AS INTEGER),
  CAST(unixepoch('subsec') * 1000 AS INTEGER)
);
