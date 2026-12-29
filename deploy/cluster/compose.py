"""Generate explicit node mounts and port assignments without copying credentials."""

import json
import os
import re
from pathlib import Path

DATABASE = "postgres:17-alpine@sha256:84962f84a57fd2e6333de040999ad81cb6497e10bbf428579955fec06c5db325"
db = {
    "image": DATABASE,
    "environment": {"POSTGRES_PASSWORD": "${DB_ADMIN:?}"},
    "healthcheck": {
        "test": ["CMD", "pg_isready", "-h", "127.0.0.1", "-U", "postgres"],
        "interval": "2s",
        "timeout": "3s",
        "retries": 30,
    },
    "volumes": ["data:/var/lib/postgresql/data"],
    "networks": ["storage"],
    "mem_limit": "2g",
    "cpus": 2,
}
services = {"database": db}
for role, port in (
    ("control", 18100),
    ("llm", 18200),
    ("mcp", 18300),
    ("agent", 18400),
):
    for replica in (1, 2):
        name = f"{role}-{replica}"
        control = role == "control"
        listener = 8081 if control else 8080
        env = {"CELESTIA_NODE": name, "CELESTIA_CLUSTER": "1"}
        if control:
            env.update(
                DATABASE_URL="postgres://celestia_app:${DB_APP:?}@database/postgres",
                SYNTHETIC_SIGNER="${SIGNER:?}",
            )
        probe = f"exec 3<>/dev/tcp/127.0.0.1/{listener}; "
        probe += r"printf 'GET /readyz HTTP/1.0\r\n\r\n' >&3; read -r v status rest <&3; test $$status = 200"
        dependencies = ["database"] if control else ["control-1", "control-2"]
        services[name] = {
            "image": "${COMPOSE_PROJECT_NAME}-" + role + ":local",
            "pull_policy": "never",
            "read_only": True,
            "cap_drop": ["ALL"],
            "security_opt": ["no-new-privileges:true"],
            "environment": env,
            "networks": ["mesh", "storage"] if control else ["mesh"],
            "depends_on": {
                dep: {"condition": "service_healthy"} for dep in dependencies
            },
            "volumes": [f"./identity/{name}:/identity:ro"],
            "ports": [f"127.0.0.1:{port+replica}:{listener}"],
            "healthcheck": {
                "test": ["CMD", "bash", "-ec", probe],
                "interval": "4s",
                "timeout": "3s",
                "retries": 15,
            },
            "stop_grace_period": "30s",
            "mem_limit": "512m",
            "cpus": 1,
        }
        if control and os.getenv("CELESTIA_PRIVATE_PROBES") == "1":
            services[name]["ports"].append(f"127.0.0.1:{18500+replica}:8082")
volume = {}
pointer = Path("target/cluster/active-volume")
if pointer.exists():
    suffix = pointer.read_text().strip()
    if not re.fullmatch("[a-f0-9]{32}", suffix):
        raise ValueError("invalid cold standby identifier")
    volume = {"name": "${COMPOSE_PROJECT_NAME}_standby_" + suffix, "external": True}
print(
    json.dumps(
        {
            "services": services,
            "volumes": {"data": volume},
            "networks": {"storage": {"internal": True}, "mesh": {}},
        },
        indent=2,
    )
)
