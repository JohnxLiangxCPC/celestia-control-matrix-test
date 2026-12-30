BEGIN;
SET LOCAL ROLE celestia_owner;
SET LOCAL search_path = celestia, pg_catalog;
CREATE TABLE webhook_deliveries (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    event_id uuid NOT NULL,
    sink uuid NOT NULL,
    state text NOT NULL DEFAULT 'queued' CHECK(state IN ('queued','sending','delivered','failed')),
    attempts integer NOT NULL DEFAULT 0 CHECK(attempts>=0),
    version bigint NOT NULL DEFAULT 1,
    next_at timestamptz NOT NULL DEFAULT now(),
    last_result text CHECK(last_result ~ '^(http_[1-5][0-9][0-9]|transport|timeout)$'),
    PRIMARY KEY(org_id,project_id,id),
    UNIQUE(org_id,project_id,event_id,sink),
    FOREIGN KEY(org_id,project_id,event_id) REFERENCES outbox
);
CREATE INDEX webhook_ready ON webhook_deliveries(org_id,project_id,sink,next_at)
    WHERE state IN ('queued','sending');
ALTER TABLE webhook_deliveries ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON webhook_deliveries TO celestia_app USING (
    org_id=nullif(current_setting('celestia.org_id',true),'')::uuid AND
    project_id=nullif(current_setting('celestia.project_id',true),'')::uuid);
GRANT INSERT,SELECT ON webhook_deliveries TO celestia_app;
GRANT UPDATE(state,attempts,version,next_at,last_result) ON webhook_deliveries TO celestia_app;
COMMIT;
