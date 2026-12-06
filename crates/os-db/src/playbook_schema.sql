-- A publication can advance past immutable canary snapshots.
DROP TRIGGER IF EXISTS sop_head_versioned_update;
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

CREATE TABLE IF NOT EXISTS playbook_runs (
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

CREATE INDEX IF NOT EXISTS idx_playbook_runs_method_version ON playbook_runs(method_id, version);

-- Count a launched trial once even after it supplies measured QA evidence.
CREATE VIEW IF NOT EXISTS playbook_trial_runs AS
SELECT method_id, version, id AS run_id FROM playbook_runs
UNION
SELECT method_id, json_extract(rubric_json, '$.method_version'), run_id FROM qa_reports
WHERE json_extract(rubric_json, '$.metrics.is_new_method_trial') = 1;
