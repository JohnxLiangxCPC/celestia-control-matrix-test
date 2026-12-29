#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
umask 077
state=target/cluster
mkdir -p "$state"
if [[ ! -e "$state/.env" ]]; then
    ( set -C
      printf 'COMPOSE_PROJECT_NAME=replicas-%s\n' "$(openssl rand -hex 6)"
      for name in DB_ADMIN DB_APP SIGNER; do printf '%s=%s\n' "$name" "$(openssl rand -hex 32)"; done
    ) >"$state/.env"
fi
while IFS='=' read -r name value; do
    case "$name" in
      DB_ADMIN|DB_APP|SIGNER|COMPOSE_PROJECT_NAME) export "$name=$value" ;;
      *) exit 1 ;;
    esac
done <"$state/.env"
if [[ ! -d "$state/identity" ]]; then
    bash deploy/cluster/identity.sh "$state/identity"
fi
python3 deploy/cluster/compose.py >"$state/compose.yaml"
compose() {
    docker compose --env-file "$state/.env" -f "$state/compose.yaml" "$@"
}
sql() {
    compose exec -T database psql -X -q -U postgres -v ON_ERROR_STOP=1 "$@"
}
case "${1:-}" in
    token) exec python3 deploy/single/token.py ;;
    stop) compose stop; exit ;;
    destroy) compose down --volumes; exit ;;
    logs) compose logs --no-color --no-log-prefix; exit ;;
    sql) sql; exit ;;
    config) compose config --quiet; exit ;;
    build|up) ;;
    *) echo 'Usage: run.sh config|build|up|token|stop|destroy|logs|sql' >&2; exit 2 ;;
esac
umask 022
cargo build --release --workspace --bins --locked
mkdir -p "$state/build"
cp deploy/cluster/Dockerfile "$state/build/"
for role in control llm mcp agent; do
    binary=$role-gateway
    if [[ $role == control ]]; then binary=control-plane; fi
    install -m755 "target/release/$binary" "$state/build/service"
    tar -cf - -C "$state/build" Dockerfile service |
        docker build -t "$COMPOSE_PROJECT_NAME-$role:local" -
done
if [[ $1 == build ]]; then exit; fi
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
compose up -d --wait
