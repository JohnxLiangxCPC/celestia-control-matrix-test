BEGIN;
SET LOCAL ROLE celestia_owner;
SET LOCAL search_path = celestia, pg_catalog;

CREATE TABLE reconciliation_reviews (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    reservation_id uuid NOT NULL,
    assignee uuid NOT NULL,
    due_at timestamptz NOT NULL,
    next_action text NOT NULL CHECK (next_action IN ('verify_usage','contact_provider','escalate')),
    version bigint NOT NULL DEFAULT 1 CHECK (version > 0),
    PRIMARY KEY (org_id, project_id, reservation_id),
    FOREIGN KEY (org_id, project_id, reservation_id) REFERENCES reservations,
    FOREIGN KEY (org_id, assignee) REFERENCES memberships
);
CREATE INDEX pending_by_age ON reservations(org_id,project_id,created_at,reservation_id)
    WHERE state='pending';
ALTER TABLE reconciliation_reviews ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON reconciliation_reviews TO celestia_app USING (
    org_id=nullif(current_setting('celestia.org_id',true),'')::uuid AND
    project_id=nullif(current_setting('celestia.project_id',true),'')::uuid);
GRANT SELECT,INSERT ON reconciliation_reviews TO celestia_app;
GRANT UPDATE(assignee,due_at,next_action,version) ON reconciliation_reviews TO celestia_app;
COMMIT;
