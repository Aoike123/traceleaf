-- Logical request-key active claim uniqueness and protocol transform pinning.

ALTER TABLE job_dispatch_ledger ADD COLUMN active_request_key TEXT;
ALTER TABLE job_dispatch_ledger ADD COLUMN protocol_transform_version TEXT;

UPDATE job_dispatch_ledger
SET active_request_key = CASE
  WHEN instr(request_key, '#r') > 0 THEN substr(request_key, 1, instr(request_key, '#r') - 1)
  ELSE request_key
END
WHERE request_key IS NOT NULL
  AND active_request_key IS NULL
  AND (
    status IN ('submitting', 'accepted', 'ambiguous')
    OR (
      status = 'resolved'
      AND (
        upstream_unbilled_proof = 0
        OR (remote_job_id IS NOT NULL AND trim(remote_job_id) <> '')
      )
    )
    OR (status = 'completed' AND request_key LIKE 'idem:%')
  )
  AND job_id = (
    SELECT j2.job_id
    FROM job_dispatch_ledger j2
    WHERE j2.request_key IS NOT NULL
      AND (
        CASE
          WHEN instr(j2.request_key, '#r') > 0 THEN substr(j2.request_key, 1, instr(j2.request_key, '#r') - 1)
          ELSE j2.request_key
        END
      ) = (
        CASE
          WHEN instr(job_dispatch_ledger.request_key, '#r') > 0 THEN substr(job_dispatch_ledger.request_key, 1, instr(job_dispatch_ledger.request_key, '#r') - 1)
          ELSE job_dispatch_ledger.request_key
        END
      )
      AND (
        j2.status IN ('submitting', 'accepted', 'ambiguous')
        OR (
          j2.status = 'resolved'
          AND (
            j2.upstream_unbilled_proof = 0
            OR (j2.remote_job_id IS NOT NULL AND trim(j2.remote_job_id) <> '')
          )
        )
        OR (j2.status = 'completed' AND j2.request_key LIKE 'idem:%')
      )
    ORDER BY j2.updated_at_ms DESC, j2.created_at_ms DESC, j2.job_id DESC
    LIMIT 1
  );

CREATE UNIQUE INDEX IF NOT EXISTS ux_job_dispatch_active_request_key
  ON job_dispatch_ledger(active_request_key)
  WHERE active_request_key IS NOT NULL;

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
      active_request_key = CASE
        WHEN (
          CASE
            WHEN json_extract(NEW.payload_json, '$.resolution.upstream_unbilled_proof') = 1 THEN 1
            ELSE upstream_unbilled_proof
          END
        ) = 1
        AND COALESCE(
          NULLIF(trim(json_extract(NEW.payload_json, '$.resolution.remote_job_id')), ''),
          remote_job_id
        ) IS NULL
        THEN NULL
        ELSE active_request_key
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
