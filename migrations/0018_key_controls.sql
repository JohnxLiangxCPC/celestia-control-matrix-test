BEGIN;
SET LOCAL ROLE celestia_owner;
SET LOCAL search_path=celestia,pg_catalog;
ALTER TABLE api_keys
    ADD COLUMN paused boolean NOT NULL DEFAULT false,
    ADD COLUMN rotated boolean NOT NULL DEFAULT false,
    ADD COLUMN team_id uuid,
    ADD COLUMN parent_key uuid,
    ADD COLUMN budget_window uuid REFERENCES budget_windows(window_id),
    ADD COLUMN rpm integer CHECK (rpm>0),
    ADD COLUMN tpm integer CHECK (tpm>0),
    ADD COLUMN minute bigint,
    ADD COLUMN requests bigint NOT NULL DEFAULT 0,
    ADD COLUMN tokens bigint NOT NULL DEFAULT 0,
    ADD FOREIGN KEY(org_id,project_id,team_id) REFERENCES team_projects,
    ADD FOREIGN KEY(org_id,project_id,parent_key) REFERENCES api_keys;
-- Old versions above one were revoked or had already been replaced.
UPDATE api_keys SET rotated=true WHERE version>1 AND revoked_at IS NULL;
GRANT UPDATE(paused,rotated,minute,requests,tokens) ON api_keys TO celestia_app;
GRANT INSERT(org_id,project_id,rank,subject_id,starts_at,ends_at,currency,ceiling)
  ON budget_windows TO celestia_app;
CREATE POLICY key_budget_only ON budget_windows AS RESTRICTIVE FOR INSERT TO celestia_app
    WITH CHECK(rank=2 AND project_id=nullif(current_setting('celestia.project_id',true),'')::uuid);
CREATE INDEX reservation_key_totals ON reservations(org_id,project_id,key_id);
COMMIT;
