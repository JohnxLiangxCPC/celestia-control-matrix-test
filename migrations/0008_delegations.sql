BEGIN;
SET LOCAL ROLE celestia_owner;
SET LOCAL search_path = celestia, pg_catalog;

ALTER TABLE tasks ADD COLUMN origin_key uuid;
ALTER TABLE tasks ADD FOREIGN KEY (org_id,project_id,origin_key) REFERENCES api_keys;
CREATE INDEX active_tasks ON tasks(org_id,project_id,principal_id,deadline)
    WHERE state NOT IN ('completed','failed','canceled');

CREATE TABLE delegations (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    task_id uuid NOT NULL,
    permission text NOT NULL,
    audience text NOT NULL,
    digest bytea NOT NULL,
    context jsonb NOT NULL,
    expires_at timestamptz NOT NULL,
    consumed_at timestamptz,
    PRIMARY KEY(org_id,project_id,task_id,permission),
    FOREIGN KEY(org_id,project_id,task_id) REFERENCES tasks,
    UNIQUE(org_id,project_id,digest)
);
ALTER TABLE delegations ENABLE ROW LEVEL SECURITY;
CREATE POLICY scope ON delegations TO celestia_app USING (
    org_id=nullif(current_setting('celestia.org_id',true),'')::uuid AND
    project_id=nullif(current_setting('celestia.project_id',true),'')::uuid);
GRANT SELECT, INSERT, UPDATE(consumed_at) ON delegations TO celestia_app;
COMMIT;
