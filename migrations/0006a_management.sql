BEGIN;
SET LOCAL ROLE celestia_owner;
SET LOCAL search_path = celestia, pg_catalog;
ALTER TABLE tasks ADD COLUMN created_at timestamptz NOT NULL DEFAULT now();
ALTER TABLE audit_events ADD COLUMN reason text;
ALTER TABLE audit_events ADD COLUMN changes jsonb;
CREATE TABLE resource_drafts (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    kind text NOT NULL,
    name text NOT NULL,
    settings jsonb NOT NULL,
    enabled boolean NOT NULL DEFAULT true,
    version bigint NOT NULL DEFAULT 1,
    PRIMARY KEY (org_id,project_id,id),
    UNIQUE (org_id,project_id,kind,name),
    FOREIGN KEY (org_id,project_id) REFERENCES projects
);
ALTER TABLE resource_drafts ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON resource_drafts TO celestia_app USING (
    org_id=nullif(current_setting('celestia.org_id',true),'')::uuid AND
    project_id=nullif(current_setting('celestia.project_id',true),'')::uuid);
GRANT SELECT,INSERT ON resource_drafts TO celestia_app;
GRANT UPDATE(settings,enabled,version) ON resource_drafts TO celestia_app;
GRANT INSERT (org_id,user_id) ON memberships TO celestia_app;
GRANT INSERT ON projects, users, role_bindings TO celestia_app;
GRANT UPDATE(role,version) ON role_bindings TO celestia_app;
COMMIT;
