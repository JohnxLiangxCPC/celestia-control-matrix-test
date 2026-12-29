BEGIN;
SET LOCAL ROLE celestia_owner;
SET LOCAL search_path = celestia, pg_catalog;
CREATE TABLE revisions (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    revision bigint NOT NULL CHECK (revision > 0),
    digest text NOT NULL,
    envelope jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, project_id, revision),
    FOREIGN KEY (org_id, project_id) REFERENCES projects
);
CREATE TABLE node_acks (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    revision bigint NOT NULL,
    node_id text NOT NULL,
    digest text NOT NULL,
    accepted boolean NOT NULL,
    reason text,
    PRIMARY KEY (org_id, project_id, revision, node_id),
    FOREIGN KEY (org_id, project_id, revision) REFERENCES revisions
);
ALTER TABLE revisions ENABLE ROW LEVEL SECURITY;
ALTER TABLE node_acks ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON revisions TO celestia_app USING (
    org_id = nullif(current_setting('celestia.org_id',true),'')::uuid AND
    project_id = nullif(current_setting('celestia.project_id',true),'')::uuid);
CREATE POLICY tenant ON node_acks TO celestia_app USING (
    org_id = nullif(current_setting('celestia.org_id',true),'')::uuid AND
    project_id = nullif(current_setting('celestia.project_id',true),'')::uuid);
GRANT SELECT, INSERT ON revisions, node_acks TO celestia_app;
GRANT UPDATE (digest,accepted,reason) ON node_acks TO celestia_app;
COMMIT;
