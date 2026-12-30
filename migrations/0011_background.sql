BEGIN;
SET LOCAL ROLE celestia_owner;
SET LOCAL search_path = celestia, pg_catalog;
ALTER TABLE response_handles
    ADD COLUMN job_status text CHECK (job_status IN
        ('queued','in_progress','completed','incomplete','cancelled','failed')),
    ADD COLUMN cancel_requested boolean NOT NULL DEFAULT false;
GRANT UPDATE (job_status,cancel_requested,waiting) ON response_handles TO celestia_app;
COMMIT;
