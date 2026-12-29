BEGIN;
SET LOCAL ROLE celestia_owner;
SET LOCAL search_path = celestia, pg_catalog;
CREATE TABLE operations (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    operation_id uuid NOT NULL,
    principal_id uuid NOT NULL,
    tool text NOT NULL,
    input_digest text NOT NULL,
    effect text NOT NULL CHECK(effect IN ('read','write')),
    outcome text NOT NULL CHECK(outcome IN ('dispatched','succeeded','failed','unknown')),
    version bigint NOT NULL DEFAULT 1,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY(org_id,project_id,operation_id),
    FOREIGN KEY(org_id,project_id) REFERENCES projects,
    FOREIGN KEY(org_id,principal_id) REFERENCES memberships
);
ALTER TABLE operations ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON operations TO celestia_app USING (
    org_id=nullif(current_setting('celestia.org_id',true),'')::uuid AND
    project_id=nullif(current_setting('celestia.project_id',true),'')::uuid);
GRANT SELECT,INSERT ON operations TO celestia_app;
GRANT UPDATE(outcome,version) ON operations TO celestia_app;
COMMIT;
