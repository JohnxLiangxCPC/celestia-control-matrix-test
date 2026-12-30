BEGIN;
SET LOCAL ROLE celestia_owner;
SET LOCAL search_path = celestia, pg_catalog;
ALTER TABLE budget_windows
    ADD COLUMN thresholds smallint[] NOT NULL DEFAULT ARRAY[80,95]::smallint[]
        CHECK (cardinality(thresholds) BETWEEN 0 AND 10
               AND array_position(thresholds,NULL) IS NULL AND 0<ALL(thresholds) AND 100>=ALL(thresholds)),
    ADD COLUMN warning_version bigint NOT NULL DEFAULT 1 CHECK (warning_version>0);
GRANT UPDATE(thresholds,warning_version) ON budget_windows TO celestia_app;
CREATE TABLE budget_warnings (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    window_id uuid NOT NULL REFERENCES budget_windows,
    threshold smallint NOT NULL CHECK(threshold BETWEEN 1 AND 100),
    spent numeric(30,12) NOT NULL,
    held numeric(30,12) NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY(window_id,threshold),
    FOREIGN KEY(org_id,project_id) REFERENCES projects
);
ALTER TABLE budget_warnings ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON budget_warnings TO celestia_app USING (
    org_id=nullif(current_setting('celestia.org_id',true),'')::uuid AND
    project_id=nullif(current_setting('celestia.project_id',true),'')::uuid);
GRANT SELECT ON budget_warnings TO celestia_app;

CREATE FUNCTION record_budget_warnings() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, celestia AS $$
BEGIN
    WITH crossed AS (
        INSERT INTO celestia.budget_warnings(org_id,project_id,window_id,threshold,spent,held)
        SELECT NEW.org_id,NEW.project_id,NEW.window_id,t,NEW.spent,NEW.held
        FROM unnest(NEW.thresholds) t
        WHERE (NEW.spent+NEW.held)*100 >= t*NEW.ceiling AND NEW.ceiling>0
        ON CONFLICT DO NOTHING RETURNING threshold
    )
    INSERT INTO celestia.outbox(org_id,project_id,kind,payload)
    SELECT NEW.org_id,NEW.project_id,'budget.threshold',
        jsonb_build_object('window_id',NEW.window_id,'threshold',threshold)
    FROM crossed;
    RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION record_budget_warnings() FROM PUBLIC;
CREATE TRIGGER thresholds_crossed AFTER INSERT OR UPDATE OF held,spent,thresholds,ceiling
    ON budget_windows FOR EACH ROW WHEN (NEW.rank=1) EXECUTE FUNCTION record_budget_warnings();
UPDATE budget_windows SET thresholds=thresholds WHERE rank=1 AND starts_at<=now() AND now()<ends_at;
COMMIT;
