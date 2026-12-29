SET ROLE celestia_owner;
SET search_path = celestia, pg_catalog;
INSERT INTO organizations (org_id,name) VALUES
 ('aaaaaaaa-0000-0000-0000-000000000000','Acme'),
 ('bbbbbbbb-0000-0000-0000-000000000000','Acme');
INSERT INTO projects (org_id, project_id, name)
 SELECT org_id,org_id,'review' FROM organizations;
INSERT INTO users (org_id,user_id,subject)
 SELECT org_id,org_id,'developer' FROM organizations;
INSERT INTO memberships (org_id,user_id) SELECT org_id,user_id FROM users;
INSERT INTO role_bindings (org_id,project_id,user_id,role)
 SELECT org_id,org_id,org_id,'developer' FROM organizations;
INSERT INTO audit_events (org_id,project_id,actor,action,resource)
 SELECT org_id,org_id,org_id,'created',org_id FROM organizations;
INSERT INTO role_bindings (org_id,project_id,user_id,role)
 SELECT org_id,org_id,org_id,'admin' FROM organizations WHERE org_id='bbbbbbbb-0000-0000-0000-000000000000';
