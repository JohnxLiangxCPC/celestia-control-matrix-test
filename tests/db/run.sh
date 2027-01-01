#!/usr/bin/env bash
set -euo pipefail
# Always start a new, disposable cluster. Never target an existing database.
POSTGRES_PASSWORD=$(openssl rand -hex 24)
export POSTGRES_PASSWORD
container=$(docker run -d --rm -e POSTGRES_PASSWORD -p 127.0.0.1::5432 postgres:17-alpine@sha256:84962f84a57fd2e6333de040999ad81cb6497e10bbf428579955fec06c5db325)
trap 'docker stop -t 10 "$container" >/dev/null' EXIT
for ((i=0; i<60; i++)); do
    if docker exec "$container" pg_isready -h 127.0.0.1 -U postgres >/dev/null; then break; fi
    sleep 1
done
sql() {
    docker exec -i "$container" psql -X -v ON_ERROR_STOP=1 -U postgres "$@"
}
sql -c 'SELECT version()'
sql <<'SQL'
CREATE ROLE celestia_owner NOLOGIN;
GRANT CREATE ON DATABASE postgres TO celestia_owner;
CREATE ROLE celestia_app LOGIN NOSUPERUSER NOBYPASSRLS;
SQL
password=$(openssl rand -hex 24)
printf "ALTER ROLE celestia_app PASSWORD '%s';\n" "$password" | sql
for pass in 1 2; do
    if [[ "$pass" == 2 ]]; then
        sql -c 'DROP SCHEMA celestia CASCADE'
    fi
    sql < migrations/0001_identity_audit_outbox.sql
    sql < tests/db/seed.sql
    sql <<'SQL'
SET ROLE celestia_app;
DO $$
BEGIN
    IF EXISTS (SELECT FROM celestia.projects) THEN RAISE EXCEPTION 'unscoped access'; END IF;
    PERFORM set_config('celestia.org_id','aaaaaaaa-0000-0000-0000-000000000000',true);
    PERFORM set_config('celestia.project_id','aaaaaaaa-0000-0000-0000-000000000000',true);
    IF (SELECT count(*) FROM celestia.projects WHERE name='review') <> 1
      OR (SELECT count(*) FROM celestia.audit_events) <> 1
    THEN RAISE EXCEPTION 'wrong tenant visibility'; END IF;
END $$;
SQL
done
owner=aaaaaaaa-0000-0000-0000-000000000000
sql -v org="$owner" -v member="$owner" < scripts/bootstrap-owner.sql
if sql -v org="$owner" -v member="$owner" < scripts/bootstrap-owner.sql 2>/dev/null; then
    echo "Duplicate bootstrap succeeded" >&2
    exit 1
fi
sql < tests/db/bootstrap-check.sql
sql < migrations/0002_registry_revisions.sql
sql < migrations/0003_budget_ledger.sql
sql < migrations/0004_mcp_operations.sql
sql < migrations/0005_agent_tasks.sql
sql < migrations/0005a_task_traces.sql
sql < migrations/0006_approvals.sql
sql < migrations/0006a_management.sql
sql < migrations/0007_replication.sql
sql < migrations/0008_delegations.sql
sql < migrations/0009_reconciliation.sql
sql < migrations/0010_response_handles.sql
sql < migrations/0011_background.sql
sql < migrations/0012_mcp_approval.sql
sql < migrations/0013_budget_warnings.sql
sql < migrations/0014_webhooks.sql
sql < migrations/0015_hosted_tools.sql
sql < migrations/0016_project_directory.sql
sql < migrations/0017_teams.sql
sql < migrations/0018_key_controls.sql
sql < tests/db/budgets.sql
addr=$(docker port "$container" 5432/tcp)
export CELESTIA_TEST_URL="postgres://celestia_app:$password@$addr/postgres"
if [[ ${CELESTIA_REVIEW_ONLY:-0} == 1 ]]; then
    timeout 180s cargo test --locked -p gateway --test review -- --ignored --nocapture
    exit 0
fi
cargo test --locked -p gateway-control --test identity --test config --test quota --test admin -- --ignored --nocapture --skip review_pending
cargo test --locked -p gateway --test models -- --ignored --nocapture
cargo test --locked -p gateway --test tools -- --ignored --nocapture
cargo test --locked -p gateway --test tasks -- --ignored --nocapture
CELESTIA_TEST_SDK="${CELESTIA_TEST_SDK:-0}" cargo test --locked -p gateway --test upstream -- --ignored --nocapture
cargo test --locked -p gateway-control --test admin review_pending -- --ignored --nocapture
