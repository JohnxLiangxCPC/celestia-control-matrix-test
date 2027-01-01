BEGIN;
SET LOCAL ROLE celestia_owner;
ALTER TABLE celestia.team_projects
  ADD COLUMN members uuid[] NOT NULL DEFAULT '{}',
  ADD COLUMN version bigint NOT NULL DEFAULT 1;
GRANT INSERT ON celestia.teams,celestia.team_projects TO celestia_app;
GRANT UPDATE(members,version) ON celestia.team_projects TO celestia_app;
COMMIT;
