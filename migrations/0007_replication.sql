BEGIN;
SET LOCAL ROLE celestia_owner;
SET LOCAL search_path = celestia, pg_catalog;
CREATE TABLE service_receipts (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    request_id uuid NOT NULL,
    node_id text NOT NULL,
    key_id uuid NOT NULL,
    resource text NOT NULL,
    context jsonb NOT NULL,
    expires_at timestamptz NOT NULL DEFAULT now()+interval '60 seconds',
    PRIMARY KEY(org_id, project_id, request_id),
    FOREIGN KEY(org_id, project_id, key_id) REFERENCES api_keys
);
CREATE INDEX receipt_deadlines ON service_receipts(expires_at);
CREATE TABLE rate_windows (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    key_id uuid NOT NULL,
    action text NOT NULL,
    window_start timestamptz NOT NULL,
    calls integer NOT NULL CHECK(calls>0),
    tokens bigint NOT NULL CHECK(tokens>=0),
    PRIMARY KEY(org_id, project_id, key_id, action, window_start),
    FOREIGN KEY(org_id, project_id, key_id) REFERENCES api_keys
);
CREATE TABLE job_leases (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    job text NOT NULL,
    node_id text NOT NULL,
    generation bigint NOT NULL,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY(org_id, project_id, job),
    FOREIGN KEY(org_id, project_id) REFERENCES projects
);
CREATE TABLE delivered_events (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    event_id uuid NOT NULL,
    delivered_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY(org_id, project_id, event_id),
    FOREIGN KEY(org_id, project_id, event_id) REFERENCES outbox
);
CREATE TABLE node_heartbeats (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    node_id text NOT NULL,
    last_seen timestamptz NOT NULL,
    PRIMARY KEY(org_id, project_id, node_id),
    FOREIGN KEY(org_id, project_id) REFERENCES projects
);
DO $$
DECLARE t text;
BEGIN
FOREACH t IN ARRAY ARRAY['service_receipts','rate_windows','job_leases','delivered_events','node_heartbeats'] LOOP
  EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
  EXECUTE format($rule$CREATE POLICY scope ON %I TO celestia_app USING (
    org_id=nullif(current_setting('celestia.org_id',true),'')::uuid AND
    project_id=nullif(current_setting('celestia.project_id',true),'')::uuid)$rule$,t);
END LOOP;
END $$;
GRANT SELECT, INSERT, DELETE ON service_receipts, rate_windows TO celestia_app;
GRANT UPDATE(calls,tokens) ON rate_windows TO celestia_app;
GRANT SELECT, INSERT, UPDATE ON node_heartbeats, job_leases TO celestia_app;
GRANT SELECT, INSERT ON delivered_events TO celestia_app;
COMMIT;
