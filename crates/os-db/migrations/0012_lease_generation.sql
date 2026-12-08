ALTER TABLE resource_leases ADD COLUMN lease_generation INTEGER NOT NULL DEFAULT 1;

CREATE TABLE IF NOT EXISTS resource_lease_seq (
  lease_key TEXT PRIMARY KEY,
  next_generation INTEGER NOT NULL CHECK (next_generation >= 1)
);
