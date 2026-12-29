#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
project=$(grep '^COMPOSE_PROJECT_NAME=' target/cluster/.env | cut -d= -f2)
[[ "$project" =~ ^replicas-[a-f0-9]{12}$ ]]
cargo build --release --locked -p llm-gateway --features conditional-poll
mkdir -p target/cluster/canary
install -m755 target/release/llm-gateway target/cluster/canary/service
tar -cf - -C deploy/cluster Dockerfile -C "$PWD/target/cluster/canary" service |
    docker build -t "$project-llm:conditional" -
