BEGIN;
SET LOCAL ROLE celestia_owner;
SET LOCAL search_path = celestia, pg_catalog;
-- Charges are per completed invocation in the parent price version's currency.
CREATE TABLE hosted_tool_prices (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    rate_id text NOT NULL,
    kind text NOT NULL CHECK(kind IN ('web_search','file_search','code_interpreter')),
    unit_price numeric(30,12) NOT NULL CHECK(unit_price>=0),
    PRIMARY KEY(org_id,project_id,rate_id,kind),
    FOREIGN KEY(org_id,project_id,rate_id) REFERENCES price_versions
);
ALTER TABLE hosted_tool_prices ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON hosted_tool_prices TO celestia_app USING (
    org_id=nullif(current_setting('celestia.org_id',true),'')::uuid AND
    project_id=nullif(current_setting('celestia.project_id',true),'')::uuid);
GRANT SELECT ON hosted_tool_prices TO celestia_app;
ALTER TABLE usage_events
    ADD COLUMN hosted_tool text CHECK(hosted_tool IN ('web_search','file_search','code_interpreter')),
    ADD COLUMN hosted_fee numeric(30,12) NOT NULL DEFAULT 0 CHECK(hosted_fee>=0 AND (hosted_tool IS NOT NULL OR hosted_fee=0));
COMMIT;
