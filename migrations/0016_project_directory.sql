BEGIN;
SET LOCAL ROLE celestia_owner;
-- Only project metadata crosses the active project boundary for an organization owner.
CREATE FUNCTION celestia.owner_projects(actor uuid)
RETURNS TABLE(project_id uuid,name text,version bigint)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog
AS $$
 SELECT p.project_id,p.name,p.version FROM celestia.projects p
 JOIN celestia.memberships m ON m.org_id=p.org_id AND m.user_id=actor AND m.is_owner
 WHERE p.org_id=nullif(current_setting('celestia.org_id',true),'')::uuid
 AND nullif(current_setting('celestia.project_id',true),'') IS NOT NULL
$$;
REVOKE ALL ON FUNCTION celestia.owner_projects(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION celestia.owner_projects(uuid) TO celestia_app;
COMMIT;
