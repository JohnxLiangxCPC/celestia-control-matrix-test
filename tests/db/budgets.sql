SET ROLE celestia_owner;
SET search_path = celestia, pg_catalog;
SET TIME ZONE 'UTC';
INSERT INTO price_versions
 SELECT org_id,project_id,'text-v1','local','mock-text','USD','2026-01-01','2026-02-01',
        0.000002,0.000001,0.000008 FROM projects;
INSERT INTO price_versions
 SELECT org_id,project_id,'text-v2','local','mock-text','USD','2026-02-01','2026-03-01',
        0.000004,0.000002,0.000016 FROM projects;
DO $$
BEGIN
    INSERT INTO price_versions
      SELECT org_id,project_id,'overlap','local','mock-text','USD','2026-01-31','2026-02-02',1,1,1 FROM projects;
    RAISE EXCEPTION 'overlapping prices accepted';
EXCEPTION WHEN exclusion_violation THEN NULL;
END $$;
INSERT INTO budget_windows(org_id,project_id,rank,subject_id,starts_at,ends_at,currency,ceiling)
 SELECT org_id,CASE WHEN level=1 THEN project_id END,level,org_id,start_time,start_time+interval '1 month','USD',1.00
 FROM projects CROSS JOIN generate_series(0,1) level
 CROSS JOIN generate_series('2026-01-01'::timestamptz,'2026-02-01',interval '1 month') start_time;
INSERT INTO price_versions
 SELECT org_id,project_id,model||'-v2','local',model,'USD','2026-02-01','2026-03-01',
        0.000004,0.000002,0.000016 FROM projects CROSS JOIN (VALUES ('offline'),('interrupted')) AS m(model);
INSERT INTO price_versions
 SELECT org_id,project_id,adapter||'-v2',adapter,'test-text','USD','2026-02-01','2026-03-01',
        0.000004,0.000002,0.000016 FROM projects CROSS JOIN (VALUES ('anthropic'),('gemini')) AS m(adapter);
INSERT INTO price_versions
 SELECT org_id,project_id,'discount-v2','local','discount','USD','2026-02-01','2026-03-01',
        0.000002,0.000001,0.000008 FROM projects;
INSERT INTO hosted_tool_prices(org_id,project_id,rate_id,kind,unit_price)
 SELECT org_id,project_id,'text-v2',kind,0.0002 FROM projects
 CROSS JOIN (VALUES ('web_search'),('file_search'),('code_interpreter')) AS m(kind);

-- Separate minute and budget fixtures for issued keys using the wall clock.
INSERT INTO price_versions
 SELECT org_id,project_id,'limited-v1','local','limited','XTS',now()-interval '1 hour',now()+interval '1 day',1,1,1 FROM projects;
INSERT INTO budget_windows(org_id,project_id,rank,subject_id,starts_at,ends_at,currency,ceiling)
 SELECT org_id,CASE WHEN level=1 THEN project_id END,level,org_id,now()-interval '1 hour',now()+interval '1 day','XTS',5
 FROM projects CROSS JOIN generate_series(0,1) level;
