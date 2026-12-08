-- Cleanup job logical keys & claim leases, attention outbox quarantine, and quota cycle natural-key uniqueness.

ALTER TABLE cleanup_jobs ADD COLUMN logical_key TEXT;
ALTER TABLE cleanup_jobs ADD COLUMN claim_token TEXT;
ALTER TABLE cleanup_jobs ADD COLUMN claim_expires_at_ms INTEGER;

CREATE INDEX IF NOT EXISTS idx_cleanup_jobs_claim
  ON cleanup_jobs(status, claim_expires_at_ms, created_at_ms, thread_id);

CREATE TABLE IF NOT EXISTS attention_outbox_quarantine (
  seq               INTEGER PRIMARY KEY,
  attention_id      TEXT NOT NULL,
  error_message     TEXT NOT NULL,
  quarantined_at_ms INTEGER NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS ux_quota_cycles_identity
  ON quota_cycles(pool_id, endpoint_id, window_kind, resets_at_ms);
