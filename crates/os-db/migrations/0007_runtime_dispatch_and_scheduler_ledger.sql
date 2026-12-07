-- Wave B4 Round 1: durable media dispatch ledger and atomic scheduler dispatch outbox.

CREATE TABLE IF NOT EXISTS job_dispatch_ledger (
  job_id              TEXT PRIMARY KEY,
  request_key         TEXT UNIQUE,
  dispatch_epoch      INTEGER NOT NULL,
  pool_id             TEXT NOT NULL,
  endpoint_id         TEXT NOT NULL,
  endpoint_generation INTEGER NOT NULL,
  driver_id           TEXT NOT NULL,
  remote_job_id       TEXT,
  status              TEXT NOT NULL,
  output_rel_path     TEXT,
  created_at_ms       INTEGER NOT NULL,
  updated_at_ms       INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_job_dispatch_request_key ON job_dispatch_ledger(request_key);
CREATE INDEX IF NOT EXISTS idx_job_dispatch_status ON job_dispatch_ledger(status);

CREATE TRIGGER IF NOT EXISTS os_pool_resolve_dispatch_ambiguity
AFTER UPDATE OF status ON attention_queue
WHEN OLD.kind = 'ambiguous_alert' AND OLD.status <> 'resolved' AND NEW.status = 'resolved'
BEGIN
  UPDATE job_dispatch_ledger
  SET status = 'resolved',
      updated_at_ms = COALESCE(NEW.resolved_at_ms, updated_at_ms)
  WHERE status = 'ambiguous'
    AND job_id = json_extract(OLD.payload_json, '$.job_id')
    AND NOT EXISTS (
      SELECT 1 FROM attention_queue a
      WHERE a.kind = 'ambiguous_alert' AND a.status <> 'resolved'
        AND json_extract(a.payload_json, '$.job_id') = job_dispatch_ledger.job_id
    );
END;

CREATE TABLE IF NOT EXISTS scheduler_dispatches (
  dispatch_id   TEXT PRIMARY KEY,
  job_id        TEXT NOT NULL REFERENCES scheduled_jobs(job_id) ON DELETE CASCADE,
  occurrence_ms INTEGER NOT NULL,
  status        TEXT NOT NULL CHECK (status IN ('pending', 'acked', 'failed')),
  claimed_at_ms INTEGER NOT NULL,
  acked_at_ms   INTEGER,
  UNIQUE(job_id, occurrence_ms)
);
CREATE INDEX IF NOT EXISTS idx_scheduler_dispatches_unacked ON scheduler_dispatches(status, claimed_at_ms);
