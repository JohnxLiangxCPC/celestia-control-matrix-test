BEGIN;
SET LOCAL ROLE celestia_owner;
SET LOCAL search_path = celestia, pg_catalog;

-- Only opaque identifiers and routing metadata. No transcript or bearer credential.
CREATE TABLE response_handles (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    response_id text NOT NULL CHECK (response_id ~ '^resp_[a-zA-Z0-9_-]{1,200}$'),
    reservation_id uuid NOT NULL,
    principal text NOT NULL,
    alias text NOT NULL,
    deployment uuid NOT NULL,
    provider text NOT NULL,
    model text NOT NULL,
    origin text NOT NULL,
    secret_ref text NOT NULL,
    waiting text[] NOT NULL,
    expires_at timestamptz NOT NULL DEFAULT now() + interval '24 hours',
    PRIMARY KEY (org_id, project_id, response_id),
    UNIQUE (org_id,project_id,reservation_id),
    FOREIGN KEY (org_id,project_id,reservation_id) REFERENCES reservations
);
CREATE INDEX response_expiry ON response_handles(org_id,project_id,expires_at);
ALTER TABLE response_handles ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON response_handles TO celestia_app USING (
    org_id=nullif(current_setting('celestia.org_id',true),'')::uuid AND
    project_id=nullif(current_setting('celestia.project_id',true),'')::uuid);
GRANT SELECT,INSERT,DELETE ON response_handles TO celestia_app;
COMMIT;
