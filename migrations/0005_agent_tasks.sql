BEGIN;
SET LOCAL ROLE celestia_owner;
SET LOCAL search_path = celestia, pg_catalog;
CREATE TABLE tasks (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    task_id uuid NOT NULL,
    principal_id uuid NOT NULL,
    parent_task_id uuid,
    agent_id text NOT NULL,
    backend text NOT NULL,
    external_id text,
    context_id text,
    request_key text NOT NULL,
    input_digest text NOT NULL,
    state text NOT NULL,
    deadline timestamptz NOT NULL,
    version bigint NOT NULL DEFAULT 1,
    native_result jsonb,
    PRIMARY KEY (org_id,project_id,task_id),
    UNIQUE (org_id,project_id,principal_id,request_key),
    UNIQUE (org_id,project_id,backend,external_id),
    FOREIGN KEY (org_id,project_id) REFERENCES projects,
    FOREIGN KEY (org_id,principal_id) REFERENCES memberships,
    FOREIGN KEY (org_id,project_id,parent_task_id) REFERENCES tasks
);
CREATE TABLE task_events (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    task_id uuid NOT NULL,
    event_id text NOT NULL,
    expected_version bigint NOT NULL,
    accepted boolean NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id,project_id,task_id,event_id),
    FOREIGN KEY (org_id,project_id,task_id) REFERENCES tasks
);
ALTER TABLE reservations ADD FOREIGN KEY (org_id,project_id,task_id) REFERENCES tasks;
ALTER TABLE tasks ENABLE ROW LEVEL SECURITY;
ALTER TABLE task_events ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON tasks TO celestia_app USING (
    org_id=nullif(current_setting('celestia.org_id',true),'')::uuid AND
    project_id=nullif(current_setting('celestia.project_id',true),'')::uuid);
CREATE POLICY tenant ON task_events TO celestia_app USING (
    org_id=nullif(current_setting('celestia.org_id',true),'')::uuid AND
    project_id=nullif(current_setting('celestia.project_id',true),'')::uuid);
GRANT SELECT,INSERT ON tasks,task_events TO celestia_app;
GRANT UPDATE (state,version,external_id,context_id,native_result) ON tasks TO celestia_app;
COMMIT;
