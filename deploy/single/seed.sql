SET ROLE celestia_owner;
SET search_path = celestia, pg_catalog;
INSERT INTO price_versions
 SELECT org_id,project_id,'text-v1','local','mock-text','USD',now()-interval '1 day',now()+interval '30 days',
        0.000002,0.000001,0.000008 FROM projects;
INSERT INTO budget_windows(org_id,project_id,rank,subject_id,starts_at,ends_at,currency,ceiling)
 SELECT org_id,CASE WHEN level=1 THEN project_id END,level,org_id,now()-interval '1 day',now()+interval '30 days','USD',100000
 FROM projects CROSS JOIN generate_series(0,1) level;
