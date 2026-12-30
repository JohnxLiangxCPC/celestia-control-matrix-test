BEGIN;
SET LOCAL ROLE celestia_owner;
SET LOCAL search_path = celestia, pg_catalog;
ALTER TABLE response_handles ADD COLUMN remote_tool text,
    ADD COLUMN approval_id text,
    ADD COLUMN consumed boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT remote_approval CHECK (approval_id IS NULL OR remote_tool IS NOT NULL);
GRANT UPDATE(consumed) ON response_handles TO celestia_app;
COMMIT;
