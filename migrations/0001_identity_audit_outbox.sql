-- Provision celestia_owner (migration role) and celestia_app (non-owner) separately.
BEGIN;
SET LOCAL ROLE celestia_owner;
CREATE SCHEMA celestia AUTHORIZATION celestia_owner;
SET LOCAL search_path = celestia, pg_catalog;

CREATE TABLE organizations (
    org_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name text NOT NULL,
    version bigint NOT NULL DEFAULT 1
);
CREATE TABLE users (
    org_id uuid NOT NULL REFERENCES organizations,
    user_id uuid NOT NULL DEFAULT gen_random_uuid(),
    subject text NOT NULL,
    version bigint NOT NULL DEFAULT 1,
    PRIMARY KEY (org_id, user_id),
    UNIQUE (org_id, subject)
);
CREATE TABLE memberships (
    org_id uuid NOT NULL,
    user_id uuid NOT NULL,
    is_owner boolean NOT NULL DEFAULT false,
    version bigint NOT NULL DEFAULT 1,
    PRIMARY KEY (org_id, user_id),
    FOREIGN KEY (org_id, user_id) REFERENCES users
);
CREATE TABLE teams (
    org_id uuid NOT NULL REFERENCES organizations,
    team_id uuid NOT NULL DEFAULT gen_random_uuid(),
    name text NOT NULL,
    version bigint NOT NULL DEFAULT 1,
    PRIMARY KEY (org_id, team_id),
    UNIQUE (org_id, name)
);
CREATE TABLE projects (
    org_id uuid NOT NULL REFERENCES organizations,
    project_id uuid NOT NULL DEFAULT gen_random_uuid(),
    name text NOT NULL,
    version bigint NOT NULL DEFAULT 1,
    PRIMARY KEY (org_id, project_id),
    UNIQUE (org_id, name)
);
CREATE TABLE team_projects (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    team_id uuid NOT NULL,
    PRIMARY KEY (org_id, project_id, team_id),
    FOREIGN KEY (org_id, project_id) REFERENCES projects,
    FOREIGN KEY (org_id, team_id) REFERENCES teams
);
CREATE TABLE role_bindings (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    user_id uuid NOT NULL,
    role text NOT NULL CHECK (role IN ('admin','developer','auditor','service')),
    version bigint NOT NULL DEFAULT 1,
    PRIMARY KEY (org_id, project_id, user_id, role),
    FOREIGN KEY (org_id, project_id) REFERENCES projects,
    FOREIGN KEY (org_id, user_id) REFERENCES memberships
);
CREATE TABLE api_keys (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    key_id uuid NOT NULL DEFAULT gen_random_uuid(),
    principal uuid NOT NULL,
    prefix text NOT NULL UNIQUE,
    verifier bytea NOT NULL CHECK (octet_length(verifier) = 32),
    permissions text[] NOT NULL,
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    version bigint NOT NULL DEFAULT 1,
    PRIMARY KEY (org_id, project_id, key_id),
    FOREIGN KEY (org_id, project_id) REFERENCES projects,
    FOREIGN KEY (org_id, principal) REFERENCES memberships
);
CREATE INDEX key_expiry ON api_keys (org_id, project_id, expires_at);
CREATE TABLE secret_refs (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    secret_ref text NOT NULL,
    version bigint NOT NULL DEFAULT 1,
    PRIMARY KEY (org_id, project_id, id),
    FOREIGN KEY (org_id, project_id) REFERENCES projects
);
CREATE TABLE audit_events (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    actor uuid NOT NULL,
    action text NOT NULL,
    resource uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, project_id, id),
    FOREIGN KEY (org_id, project_id) REFERENCES projects,
    FOREIGN KEY (org_id, actor) REFERENCES memberships
);
CREATE INDEX audit_history ON audit_events (org_id, project_id, created_at);
CREATE TABLE outbox (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    event_id uuid NOT NULL DEFAULT gen_random_uuid(),
    kind text NOT NULL,
    payload jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    sent_at timestamptz,
    PRIMARY KEY (org_id, project_id, event_id),
    FOREIGN KEY (org_id, project_id) REFERENCES projects
);
CREATE INDEX unsent ON outbox (org_id, project_id, created_at) WHERE sent_at IS NULL;
CREATE TABLE idempotency_records (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    principal uuid NOT NULL,
    action text NOT NULL,
    idempotency_key text NOT NULL,
    payload_digest bytea NOT NULL,
    result_id uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, project_id, principal, action, idempotency_key),
    FOREIGN KEY (org_id, project_id) REFERENCES projects,
    FOREIGN KEY (org_id, principal) REFERENCES memberships
);

-- Unset settings and the empty string left by SET LOCAL both deny access.
DO $$
DECLARE
    relation text;
    predicate text;
BEGIN
    FOREACH relation IN ARRAY ARRAY['organizations','users','memberships','teams','projects',
        'team_projects','role_bindings','api_keys','secret_refs','audit_events','outbox','idempotency_records']
    LOOP
        predicate := $p$org_id = nullif(current_setting('celestia.org_id',true),'')::uuid$p$;
        IF relation NOT IN ('organizations','users','memberships','teams') THEN
            predicate := predicate || $p$ AND project_id = nullif(current_setting('celestia.project_id',true),'')::uuid$p$;
        END IF;
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', relation);
        EXECUTE format('CREATE POLICY tenant ON %I TO celestia_app USING (%s) WITH CHECK (%s)',
                       relation, predicate, predicate);
    END LOOP;
END $$;
GRANT USAGE ON SCHEMA celestia TO celestia_app;
GRANT SELECT ON ALL TABLES IN SCHEMA celestia TO celestia_app;
GRANT INSERT ON audit_events, api_keys, idempotency_records, outbox TO celestia_app;
GRANT UPDATE (expires_at, revoked_at, version) ON api_keys TO celestia_app;
GRANT UPDATE (sent_at) ON outbox TO celestia_app;
COMMIT;
