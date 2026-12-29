-- Run locally as migration owner with psql -v ON_ERROR_STOP=1 -v org=... -v member=...
BEGIN;
SET LOCAL ROLE celestia_owner;
CREATE TABLE IF NOT EXISTS celestia.owner_bootstrap (
    singleton boolean PRIMARY KEY CHECK (singleton),
    org_id uuid NOT NULL,
    user_id uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    FOREIGN KEY (org_id, user_id) REFERENCES celestia.memberships
);
INSERT INTO celestia.owner_bootstrap (singleton,org_id,user_id)
VALUES (true, :'org'::uuid, :'member'::uuid);
UPDATE celestia.memberships SET is_owner = true, version = version + 1
WHERE org_id = :'org'::uuid AND user_id = :'member'::uuid;
COMMIT;
