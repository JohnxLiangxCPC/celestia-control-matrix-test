BEGIN;
SET LOCAL ROLE celestia_owner;
SET LOCAL search_path = celestia, pg_catalog;
CREATE EXTENSION IF NOT EXISTS btree_gist WITH SCHEMA celestia;
CREATE TABLE price_versions (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    rate_id text NOT NULL,
    provider text NOT NULL,
    model text NOT NULL,
    currency text NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
    effective_from timestamptz NOT NULL,
    effective_until timestamptz NOT NULL CHECK (effective_until > effective_from),
    input_price numeric(30,12) NOT NULL CHECK (input_price >= 0),
    cached_price numeric(30,12) NOT NULL CHECK (cached_price >= 0),
    output_price numeric(30,12) NOT NULL CHECK (output_price >= 0),
    PRIMARY KEY (org_id,project_id,rate_id),
    EXCLUDE USING gist (org_id WITH =, project_id WITH =, provider WITH =, model WITH =, currency WITH =,
        tstzrange(effective_from,effective_until,'[)') WITH &&),
    FOREIGN KEY (org_id,project_id) REFERENCES projects
);
CREATE TABLE budget_windows (
    org_id uuid NOT NULL REFERENCES organizations,
    project_id uuid,
    window_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    -- Lock ranks 0,1,2,3 correspond to org, project, key and task.
    rank smallint NOT NULL CHECK (rank BETWEEN 0 AND 3),
    subject_id uuid NOT NULL,
    starts_at timestamptz NOT NULL,
    ends_at timestamptz NOT NULL CHECK (ends_at > starts_at),
    currency text NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
    ceiling numeric(30,12) NOT NULL CHECK (ceiling >= 0),
    held numeric(30,12) NOT NULL DEFAULT 0 CHECK (held >= 0),
    spent numeric(30,12) NOT NULL DEFAULT 0 CHECK (spent >= 0),
    CHECK ((rank=0)=(project_id IS NULL)),
    CHECK (rank<>0 OR subject_id=org_id),
    CHECK (rank<>1 OR subject_id=project_id),
    UNIQUE NULLS NOT DISTINCT (org_id,project_id,rank,subject_id,starts_at,currency),
    EXCLUDE USING gist (org_id WITH =, (coalesce(project_id,org_id)) WITH =,rank WITH =,subject_id WITH =,currency WITH =,
        tstzrange(starts_at,ends_at,'[)') WITH &&),
    FOREIGN KEY (org_id,project_id) REFERENCES projects
);
CREATE TABLE reservations (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    reservation_id uuid NOT NULL DEFAULT gen_random_uuid(),
    attempt_id uuid NOT NULL,
    request_id uuid NOT NULL,
    key_id uuid,
    task_id uuid,
    rate_id text NOT NULL,
    estimate numeric(30,12) NOT NULL CHECK (estimate>0),
    windows uuid[] NOT NULL,
    state text NOT NULL CHECK (state IN ('held','dispatched','released','pending','posted')),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id,project_id,reservation_id),
    UNIQUE (org_id,project_id,attempt_id),
    FOREIGN KEY (org_id,project_id,key_id) REFERENCES api_keys,
    FOREIGN KEY (org_id,project_id,rate_id) REFERENCES price_versions
);
CREATE INDEX unsettled ON reservations(org_id,project_id,created_at)
    WHERE state IN ('held','dispatched','pending');
CREATE TABLE usage_events (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    reservation_id uuid NOT NULL,
    event_id uuid NOT NULL,
    input_uncached bigint NOT NULL CHECK(input_uncached>=0),
    input_cached bigint NOT NULL CHECK(input_cached>=0),
    output bigint NOT NULL CHECK(output>=0),
    PRIMARY KEY(org_id,project_id,event_id),
    FOREIGN KEY(org_id,project_id,reservation_id) REFERENCES reservations
);
CREATE TABLE ledger_entries (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    entry_id uuid NOT NULL,
    reservation_id uuid NOT NULL,
    amount numeric(30,12) NOT NULL,
    currency text NOT NULL,
    reason text,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY(org_id,project_id,entry_id),
    FOREIGN KEY(org_id,project_id,reservation_id) REFERENCES reservations,
    CHECK (reason IS NOT NULL OR amount>=0)
);
CREATE UNIQUE INDEX original_charge ON ledger_entries(org_id,project_id,reservation_id)
    WHERE reason IS NULL;
ALTER TABLE budget_windows ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON budget_windows TO celestia_app USING (
    org_id=nullif(current_setting('celestia.org_id',true),'')::uuid AND
    (rank=0 OR project_id=nullif(current_setting('celestia.project_id',true),'')::uuid));
DO $$
DECLARE relation text;
BEGIN
    FOREACH relation IN ARRAY ARRAY['price_versions','reservations','usage_events','ledger_entries'] LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',relation);
        EXECUTE format($p$CREATE POLICY tenant ON %I TO celestia_app USING (
          org_id=nullif(current_setting('celestia.org_id',true),'')::uuid AND
          project_id=nullif(current_setting('celestia.project_id',true),'')::uuid)$p$,relation);
    END LOOP;
END $$;
GRANT SELECT ON price_versions,budget_windows,reservations,usage_events,ledger_entries TO celestia_app;
GRANT UPDATE (held,spent) ON budget_windows TO celestia_app;
GRANT INSERT ON reservations,usage_events,ledger_entries TO celestia_app;
GRANT UPDATE (state) ON reservations TO celestia_app;
COMMIT;
