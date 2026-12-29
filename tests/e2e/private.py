"""Probe test-only loopback TLS ports using ephemeral registered client leaves."""

from http.client import HTTPResponse, RemoteDisconnected
from pathlib import Path
import json
import ssl
import socket
import time
import uuid

from cluster import (
    CONTROL,
    AGENT,
    TASK,
    LLM,
    MCP,
    TOOL,
    CHAT,
    token,
    eventually,
    ready,
    sql,
)
from single import ORG, BASE, request, issue, revoke


def rpc(node, path, body=None, expected=200, control=1, tag=None):
    root = Path("target/cluster/identity")
    ctx = ssl.create_default_context(cafile=str(root / "ca.pem"))
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    if node:
        ctx.load_cert_chain(root / node / "cert.pem", root / node / "key.pem")
    host = f"control-{control}"
    with socket.create_connection(("127.0.0.1", 18500 + control), timeout=10) as sock:
        with ctx.wrap_socket(sock, server_hostname=host) as stream:
            data = json.dumps(body).encode() if body is not None else b""
            method = "POST" if data else "GET"
            headers = f"{method} /internal/v1/{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {len(data)}\r\n"
            if tag:
                headers += f'If-None-Match: "{tag}"\r\n'
            stream.sendall((headers + "\r\n").encode() + data)
            with HTTPResponse(stream) as response:
                response.begin()
                assert response.status == expected, (
                    path.split("?")[0],
                    response.status,
                    expected,
                )
                return json.loads(response.read()) if expected == 200 else None


def run():
    eventually(ready)
    path = f"snapshots/{ORG}?node_id=agent-1&supported_versions=1"
    try:
        rpc(None, path)
    except (ssl.SSLError, RemoteDisconnected, ConnectionResetError):
        pass
    else:
        raise AssertionError("TLS accepted anonymous client")
    rpc("llm-1", path, expected=403)
    rpc("agent-1", path[:-1] + "2", expected=412)
    snapshot = rpc("agent-1", path)
    rpc("agent-1", path, expected=304, tag=snapshot["digest"])
    rpc("agent-1", "operations", {}, 403)
    identity = token()
    grant = issue(identity, port=CONTROL[0])
    key = grant["key"]
    try:
        task = request(
            "/api/v1/tasks",
            key,
            TASK,
            202,
            {"Idempotency-Key": str(uuid.uuid4())},
            port=AGENT[0],
        )
        task_id = str(uuid.UUID(task["task_id"]))
        ctx = rpc(
            "agent-1",
            "authorize",
            dict(
                credentials=key,
                action="agent",
                resource="review",
                revision=snapshot["revision"],
            ),
        )
        data = dict(
            request_id=ctx["request_id"],
            task_id=task_id,
            audience="llm",
            scope=["model:review"],
            expires_at=int(time.time()) + 45,
        )
        rpc("agent-2", "delegations", data, 403)
        rpc("agent-1", "delegations", dict(data, scope=["tool:github__merge_pr"]), 403)
        rpc("agent-1", "delegations", dict(data, task_id=str(uuid.uuid4())), 403)
        rpc("agent-1", "delegations", dict(data, expires_at=int(time.time()) + 90), 403)
        dg = rpc("agent-1", "delegations", data, control=2)["token"]
        rpc("agent-1", "delegations", data, 403)
        request("/mcp/github", dg, TOOL, 403, port=MCP[0])
        request("/v1/chat/completions", dg, CHAT, port=LLM[1])
        request("/v1/chat/completions", dg, CHAT, 403, port=LLM[0])
        assert (
            sql(
                f"SELECT count(*) FROM celestia.reservations WHERE task_id='{task_id}' AND state='posted'"
            )
            == "1"
        )
        tools = rpc(
            "agent-1",
            "delegations",
            dict(data, audience="mcp", scope=["tool:github__read_pr"]),
        )["token"]
        request("/api/v1/tasks/" + task_id + "/cancel", key, {}, port=AGENT[1])
        request("/mcp/github", tools, TOOL, 403, port=MCP[1])
    finally:
        revoke(identity, grant["id"], port=CONTROL[1])
    print(
        "TLS identity, ETag, version rejection and single-use task-bound delegation passed"
    )


if __name__ == "__main__":
    run()
