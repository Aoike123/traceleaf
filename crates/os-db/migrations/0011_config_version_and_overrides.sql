-- Persist monotonic runtime config version, explicit thread ComboHub override tracking,
-- and align legacy unowned threads strictly under unambiguous ownership rules.

CREATE TABLE IF NOT EXISTS runtime_meta (
  key   TEXT PRIMARY KEY NOT NULL,
  value TEXT NOT NULL
);

INSERT OR IGNORE INTO runtime_meta (key, value) VALUES ('config_version', '1');

ALTER TABLE threads
  ADD COLUMN combo_hub_explicit INTEGER NOT NULL DEFAULT 0 CHECK (combo_hub_explicit IN (0, 1));

UPDATE threads
SET combo_hub_explicit = 1
WHERE combo_hub_id IS NOT NULL;

-- Claim only a unique employee in the same workspace and studio.
UPDATE threads
SET employee_id = (
  SELECT MIN(e.id) FROM employees e
  WHERE e.view_kind = threads.studio_id AND e.workspace_id = threads.workspace_id
    AND e.role_id = threads.role_id
  HAVING COUNT(*) = 1
)
WHERE employee_id IS NULL;
