CREATE TABLE IF NOT EXISTS endpoint_generation_seq (
  id              INTEGER PRIMARY KEY CHECK (id = 1),
  next_generation INTEGER NOT NULL CHECK (next_generation >= 1)
);
INSERT OR IGNORE INTO endpoint_generation_seq (id, next_generation) VALUES (1, 1);

CREATE TABLE IF NOT EXISTS endpoint_generations (
  endpoint_id TEXT PRIMARY KEY,
  generation  INTEGER NOT NULL CHECK (generation >= 1),
  active      INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1))
);

INSERT OR IGNORE INTO endpoint_generations (endpoint_id, generation, active)
SELECT id, 1, 1 FROM pool_endpoints ORDER BY id ASC;

UPDATE endpoint_generation_seq
SET next_generation = MAX(
  next_generation,
  COALESCE((SELECT MAX(generation) + 1 FROM endpoint_generations), 1)
)
WHERE id = 1;

CREATE TRIGGER IF NOT EXISTS os_pool_endpoint_generation_after_delete
AFTER DELETE ON pool_endpoints
BEGIN
  INSERT INTO endpoint_generations (endpoint_id, generation, active)
  VALUES (OLD.id, 1, 0)
  ON CONFLICT(endpoint_id) DO UPDATE SET active = 0;
END;
