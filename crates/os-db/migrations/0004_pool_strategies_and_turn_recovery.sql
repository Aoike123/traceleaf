CREATE TABLE IF NOT EXISTS pool_strategies (
  pool_id       TEXT PRIMARY KEY NOT NULL,
  strategy      TEXT NOT NULL CHECK (strategy IN (
    'sticky_priority', 'most_remaining', 'expiring_soon', 'weighted_round_robin', 'lowest_latency'
  )),
  updated_at_ms INTEGER NOT NULL
);
