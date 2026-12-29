#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
umask 077
state=target/synthetic
if [[ ${CELESTIA_COMPARISON:-0} == 1 ]]; then state=target/comparison; fi
mkdir -p "$state"
if [[ ! -e "$state/.env" ]]; then
    ( set -C
      printf 'COMPOSE_PROJECT_NAME=celestia-%s\n' "$(openssl rand -hex 6)"
      for name in DB_ADMIN DB_APP SIGNER; do
          printf '%s=%s\n' "$name" "$(openssl rand -hex 32)"
      done
    ) >"$state/.env"
fi
while IFS='=' read -r name value; do
    case "$name" in
      DB_ADMIN|DB_APP|SIGNER|COMPOSE_PROJECT_NAME) export "$name=$value" ;;
      *) exit 1 ;;
    esac
done <"$state/.env"
compose() {
    docker compose --env-file "$state/.env" -f deploy/single/compose.yaml "$@"
}
sql() {
    compose exec -T database psql -X -q -U postgres -v ON_ERROR_STOP=1 "$@"
}
case "${1:-}" in
    token) exec python3 deploy/single/token.py ;;
    stop) compose stop; exit ;;
    destroy) compose down --volumes; exit ;;
    logs) compose logs gateway; exit ;;
    sql) sql; exit ;;
    up) ;;
    *) echo 'Usage: run.sh up|token|stop|destroy|logs|sql' >&2; exit 2 ;;
esac
umask 022
cargo build --locked --release -p gateway
(cd dashboard && npm ci && npm run generate && npm run build)
mkdir -p "$state/build"
cp target/release/gateway deploy/single/Dockerfile "$state/build/"
chmod 755 "$state/build/gateway"
# Only send the binary, dashboard build and image recipe to the daemon.
tar -cf - -C "$state/build" gateway Dockerfile -C "$PWD/dashboard" --transform='s,^dist,dashboard,' dist |
    docker build -t "$COMPOSE_PROJECT_NAME:local" -
compose up -d --wait database
if [[ $(sql -Atc "SELECT to_regnamespace('celestia') IS NULL") == t ]]; then
    sql <<SQL
CREATE ROLE celestia_owner NOLOGIN;
GRANT CREATE ON DATABASE postgres TO celestia_owner;
CREATE ROLE celestia_app LOGIN NOSUPERUSER NOBYPASSRLS PASSWORD '$DB_APP';
SQL
    for migration in migrations/*.sql; do sql < "$migration"; done
    sql < tests/db/seed.sql
    owner=aaaaaaaa-0000-0000-0000-000000000000
    sql -v org="$owner" -v member="$owner" < scripts/bootstrap-owner.sql
    sql < deploy/single/seed.sql
fi
compose up -d --wait gateway
curl --fail --silent --show-error "http://127.0.0.1:${ADMIN_PORT:-8081}/metrics"
