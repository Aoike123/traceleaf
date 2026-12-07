-- Durable dispatch leases, ambiguity proof tracking, and session cleanup queue.

ALTER TABLE job_dispatch_ledger ADD COLUMN owner_lease_id TEXT;
ALTER TABLE job_dispatch_ledger ADD COLUMN lease_expires_at_ms INTEGER;
ALTER TABLE job_dispatch_ledger ADD COLUMN ambiguous_ever INTEGER NOT NULL DEFAULT 0 CHECK (ambiguous_ever IN (0, 1));
ALTER TABLE job_dispatch_ledger ADD COLUMN upstream_unbilled_proof INTEGER NOT NULL DEFAULT 0 CHECK (upstream_unbilled_proof IN (0, 1));
ALTER TABLE job_dispatch_ledger ADD COLUMN resolution_proof_json TEXT;
ALTER TABLE job_dispatch_ledger ADD COLUMN request_fingerprint TEXT;

UPDATE job_dispatch_ledger
SET ambiguous_ever = 1
WHERE status IN ('ambiguous', 'resolved');

DROP TRIGGER IF EXISTS os_pool_resolve_dispatch_ambiguity;
CREATE TRIGGER os_pool_resolve_dispatch_ambiguity
AFTER UPDATE OF status ON attention_queue
WHEN OLD.kind = 'ambiguous_alert' AND OLD.status <> 'resolved' AND NEW.status = 'resolved'
BEGIN
  UPDATE job_dispatch_ledger
  SET status = 'resolved',
      ambiguous_ever = 1,
      owner_lease_id = NULL,
      lease_expires_at_ms = NULL,
      remote_job_id = COALESCE(
        NULLIF(trim(json_extract(NEW.payload_json, '$.resolution.remote_job_id')), ''),
        remote_job_id
      ),
      upstream_unbilled_proof = CASE
        WHEN json_extract(NEW.payload_json, '$.resolution.upstream_unbilled_proof') = 1 THEN 1
        ELSE upstream_unbilled_proof
      END,
      resolution_proof_json = COALESCE(
        json_extract(NEW.payload_json, '$.resolution.proof'),
        resolution_proof_json
      ),
      updated_at_ms = COALESCE(NEW.resolved_at_ms, updated_at_ms)
  WHERE status = 'ambiguous'
    AND job_id = json_extract(OLD.payload_json, '$.job_id')
    AND NOT EXISTS (
      SELECT 1 FROM attention_queue a
      WHERE a.kind = 'ambiguous_alert' AND a.status <> 'resolved'
        AND json_extract(a.payload_json, '$.job_id') = job_dispatch_ledger.job_id
    );
END;

CREATE TABLE IF NOT EXISTS cleanup_jobs (
  thread_id     TEXT PRIMARY KEY,
  capture_dir   TEXT NOT NULL,
  worktree_key  TEXT,
  status        TEXT NOT NULL CHECK (status IN ('pending', 'completed', 'failed')),
  last_error    TEXT,
  attempts      INTEGER NOT NULL DEFAULT 0,
  created_at_ms INTEGER NOT NULL,
  updated_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_cleanup_jobs_status ON cleanup_jobs(status, updated_at_ms);
