BEGIN;
SET LOCAL ROLE celestia_owner;
SET LOCAL search_path = celestia, pg_catalog;
CREATE TABLE approvals (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    principal uuid NOT NULL,
    approver uuid NOT NULL,
    action text NOT NULL,
    input_digest bytea NOT NULL,
    expires_at timestamptz NOT NULL,
    consumed_at timestamptz,
    PRIMARY KEY (org_id,project_id,id),
    FOREIGN KEY (org_id,project_id) REFERENCES projects,
    FOREIGN KEY (org_id,principal) REFERENCES memberships,
    FOREIGN KEY (org_id,approver) REFERENCES memberships
);
ALTER TABLE approvals ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON approvals TO celestia_app USING (
    org_id=nullif(current_setting('celestia.org_id',true),'')::uuid AND
    project_id=nullif(current_setting('celestia.project_id',true),'')::uuid);
GRANT SELECT,INSERT ON approvals TO celestia_app;
GRANT UPDATE(consumed_at) ON approvals TO celestia_app;
COMMIT;
