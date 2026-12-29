-- A second bootstrap must fail even if the first owner changes later.
DO $$
BEGIN
    IF (SELECT count(*) FROM celestia.memberships WHERE is_owner) <> 1
    THEN RAISE EXCEPTION 'owner bootstrap failed'; END IF;
END $$;
