-- Cleanup job logical keys & claim leases, attention outbox quarantine, and quota cycle natural-key uniqueness.

ALTER TABLE cleanup_jobs ADD COLUMN logical_key TEXT;
ALTER TABLE cleanup_jobs ADD COLUMN claim_token TEXT;
ALTER TABLE cleanup_jobs ADD COLUMN claim_expires_at_ms INTEGER;

-- Portable capture directory segments are the thread ID itself. The migration
-- runner hashes the remaining IDs in this transaction using the capture naming rule.
UPDATE cleanup_jobs SET logical_key = 'browser_captures/' || thread_id
WHERE length(CAST(thread_id AS BLOB)) BETWEEN 1 AND 128
  AND instr(thread_id, char(0)) = 0 AND thread_id NOT GLOB '*[^a-z0-9_-]*'
  AND thread_id NOT IN ('con','prn','aux','nul')
  AND thread_id NOT GLOB 'com[1-9]' AND thread_id NOT GLOB 'lpt[1-9]';

CREATE INDEX IF NOT EXISTS idx_cleanup_jobs_claim
  ON cleanup_jobs(status, claim_expires_at_ms, created_at_ms, thread_id);

CREATE TABLE IF NOT EXISTS attention_outbox_quarantine (
  seq               INTEGER PRIMARY KEY,
  attention_id      TEXT NOT NULL,
  error_message     TEXT NOT NULL,
  quarantined_at_ms INTEGER NOT NULL
);

-- Keep the smallest cycle ID, retain extrema (usage is cumulative), and keep
-- the first available valuation and calibration in stable cycle ID order.
CREATE TEMP TABLE cycle_merge AS
SELECT id, MIN(id) OVER (
  PARTITION BY pool_id, endpoint_id, window_kind, resets_at_ms
) AS survivor FROM quota_cycles;
CREATE INDEX temp.cycle_merge_survivor ON cycle_merge(survivor, id);
CREATE UNIQUE INDEX temp.cycle_merge_id ON cycle_merge(id);

UPDATE quota_cycles AS q
SET (cycle_start_ms, ended_at_ms, peak_used_fraction, external_used_fraction, frozen) = (
  SELECT MIN(c.cycle_start_ms), MAX(c.ended_at_ms), MAX(c.peak_used_fraction),
         MAX(c.external_used_fraction), MAX(c.frozen)
  FROM cycle_merge m JOIN quota_cycles c ON c.id = m.id WHERE m.survivor = q.id
), implied_value_usd = (
  SELECT c.implied_value_usd FROM cycle_merge m JOIN quota_cycles c ON c.id = m.id
  WHERE m.survivor = q.id AND c.implied_value_usd IS NOT NULL ORDER BY m.id LIMIT 1
), calibration_json = (
  SELECT c.calibration_json FROM cycle_merge m JOIN quota_cycles c ON c.id = m.id
  WHERE m.survivor = q.id AND c.calibration_json IS NOT NULL ORDER BY m.id LIMIT 1
)
WHERE id IN (SELECT survivor FROM cycle_merge WHERE id <> survivor);

CREATE TEMP TABLE sample_merge AS
SELECT MIN(o.id) AS id, m.survivor, o.observed_at_ms,
       MAX(o.used_fraction) AS used_fraction, MAX(o.is_saturated) AS is_saturated
FROM quota_observations o JOIN cycle_merge m ON m.id = o.cycle_id
WHERE m.survivor IN (SELECT survivor FROM cycle_merge WHERE id <> survivor)
GROUP BY m.survivor, o.observed_at_ms;

DELETE FROM quota_observations
WHERE cycle_id IN (SELECT id FROM cycle_merge WHERE survivor IN (SELECT survivor FROM sample_merge))
  AND id NOT IN (SELECT id FROM sample_merge);
UPDATE quota_observations AS o
SET cycle_id = s.survivor, used_fraction = s.used_fraction, is_saturated = s.is_saturated
FROM sample_merge s WHERE o.id = s.id;

DELETE FROM quota_cycles WHERE id IN (SELECT id FROM cycle_merge WHERE id <> survivor);
DROP TABLE sample_merge;
DROP TABLE cycle_merge;

CREATE UNIQUE INDEX IF NOT EXISTS ux_quota_cycles_identity
  ON quota_cycles(pool_id, endpoint_id, window_kind, resets_at_ms);
