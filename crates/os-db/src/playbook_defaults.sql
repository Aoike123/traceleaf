-- Install missing defaults without replacing a configured role or published head.
WITH roles(id) AS (VALUES ('researcher'), ('writer'), ('coder'), ('reviewer'),
                          ('director'), ('media_producer'), ('qa_auditor'), ('dept_head')),
     tiers(id, label, model, effort, cap) AS (
       VALUES ('flagship', 'Flagship', 'gpt-5.4', 'high', 1000000),
              ('balanced', 'Balanced', 'gpt-5.4-mini', 'medium', 250000),
              ('budget', 'Budget', 'gpt-5.4-mini', 'low', 50000)
     )
INSERT INTO role_profiles(profile_id, role_id, tier, name, model, reasoning_effort,
                          daily_token_cap, created_at, updated_at)
SELECT roles.id || ':' || tiers.id, roles.id, tiers.id, roles.id || ' / ' || label,
       model, effort, cap, CAST(unixepoch('subsec') * 1000 AS INTEGER),
       CAST(unixepoch('subsec') * 1000 AS INTEGER)
FROM roles CROSS JOIN tiers WHERE true ON CONFLICT DO NOTHING;

-- Stage only new methods so a pre-migration method with the same id keeps its history.
CREATE TEMP TABLE meridian_seed_methods (definition TEXT NOT NULL);
WITH builtins(body) AS (VALUES
('{
  "id":"mcn-short-video-v1","scope":"video","title":"Short video production","version":1,
  "steps":[
    {"id":"brief","title":"Research the topic","owner_role":"researcher","expected_outputs":["brief"]},
    {"id":"script","title":"Write the script and shot list","owner_role":"writer","expected_outputs":["script","shot_list"]},
    {"id":"produce","title":"Produce the video","owner_role":"media_producer","expected_outputs":["video"]},
    {"id":"qa","title":"Review the export","owner_role":"qa_auditor","expected_outputs":["qa_report"]}
  ],
  "role_overrides":[],
  "gates":[{"after_step":"qa","programmatic_checks":["duration_range","audio_sync","budget_cap"],"human_confirm":true}],
  "pitfall_notes":[]
}'),
('{
  "id":"code-crud-feature-v1","scope":"code","title":"CRUD feature delivery","version":1,
  "steps":[
    {"id":"design","title":"Define the schema and contracts","owner_role":"director","expected_outputs":["design"]},
    {"id":"implement","title":"Implement the migration and data access","owner_role":"coder","expected_outputs":["implementation"]},
    {"id":"test","title":"Exercise the CRUD operations","owner_role":"coder","expected_outputs":["tests"]},
    {"id":"review","title":"Review the change","owner_role":"reviewer","expected_outputs":["review"]}
  ],
  "role_overrides":[],
  "gates":[{"after_step":"review","programmatic_checks":["typecheck","tests","no_p0_p1"],"human_confirm":true}],
  "pitfall_notes":[]
}'))
INSERT INTO meridian_seed_methods SELECT body FROM builtins
WHERE NOT EXISTS (SELECT 1 FROM sop_methods WHERE id = body ->> 'id');

INSERT INTO sop_methods(id, studio_id, title, version, method_json, gates_json, updated_at_ms)
SELECT definition ->> 'id', definition ->> 'scope', definition ->> 'title', 1,
       definition, definition -> 'gates', CAST(unixepoch('subsec') * 1000 AS INTEGER)
FROM meridian_seed_methods;

INSERT INTO sop_method_versions(version_id, method_id, version_num, definition_json,
                                changelog, canary_state, created_by, created_at)
SELECT id || ':v1', id, 1, method_json, 'Initial built-in method', 'active', 'system', updated_at_ms
FROM sop_methods JOIN meridian_seed_methods ON id = definition ->> 'id';
DROP TABLE temp.meridian_seed_methods;
