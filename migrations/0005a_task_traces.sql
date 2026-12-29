BEGIN;
SET LOCAL ROLE celestia_owner;
SET LOCAL search_path = celestia, pg_catalog;
CREATE TABLE task_traces (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    task_id uuid NOT NULL,
    trace_id text NOT NULL,
    request_id uuid NOT NULL,
    principal_id uuid NOT NULL,
    agent_id text NOT NULL,
    action text NOT NULL,
    outcome text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id,project_id,task_id,request_id),
    FOREIGN KEY (org_id,project_id,task_id) REFERENCES tasks,
    FOREIGN KEY (org_id,principal_id) REFERENCES memberships
);
ALTER TABLE task_traces ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON task_traces TO celestia_app USING (
    org_id=nullif(current_setting('celestia.org_id',true),'')::uuid AND
    project_id=nullif(current_setting('celestia.project_id',true),'')::uuid);
GRANT SELECT,INSERT ON task_traces TO celestia_app;
COMMIT;
