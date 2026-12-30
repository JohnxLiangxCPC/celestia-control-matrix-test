"""Real HTTP smoke for the local synthetic project. Never print credentials."""

import json
import os
import subprocess
import time
import uuid
from urllib.error import HTTPError
from urllib.request import Request, build_opener, ProxyHandler, HTTPRedirectHandler

ORG = "aaaaaaaa-0000-0000-0000-000000000000"
BASE = "/admin/v1/orgs/" + ORG + "/projects/" + ORG
DATA = "http://127.0.0.1:" + os.getenv("DATA_PORT", "8080")
ADMIN = "http://127.0.0.1:" + os.getenv("ADMIN_PORT", "8081")


class LocalOnly(HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


client = build_opener(ProxyHandler({}), LocalOnly())


def request(
    path,
    token="",
    body=None,
    expected=200,
    headers=None,
    admin=False,
    *,
    port=None,
    method=None,
):
    target = ADMIN if admin or path.startswith("/admin/") else DATA
    if port is not None:
        target = f"http://127.0.0.1:{int(port)}"
    values = {"Content-Type": "application/json", **(headers or {})}
    if token:
        values["Authorization"] = "Bearer " + token
    raw = json.dumps(body).encode() if body is not None else None
    try:
        response = client.open(
            Request(target + path, raw, values, method=method), timeout=10
        )
    except HTTPError as error:
        response = error
    with response:
        if isinstance(expected, tuple):
            assert response.status in expected, (path, response.status, expected)
            return response.status
        assert response.status == expected, (path, response.status, expected)
        text = response.read().decode()
        if response.headers.get_content_type() == "application/json":
            return json.loads(text)
        return text


def token():
    return subprocess.check_output(
        ["bash", "deploy/single/run.sh", "token"], text=True
    ).strip()


def issue(identity, port=None):
    return request(
        BASE + "/keys",
        identity,
        {
            "principal": ORG,
            "permissions": ["model:review", "tool:github__read_pr", "agent:review"],
            "reason": "synthetic verification",
            "expires_ms": int(time.time() + 3600) * 1000,
            "confirm": True,
        },
        headers={"Idempotency-Key": str(uuid.uuid4())},
        port=port,
    )


def revoke(identity, key_id, port=None):
    request(
        BASE + "/keys/" + key_id + "/revoke",
        identity,
        {"reason": "synthetic cleanup", "confirm": True},
        headers={"If-Match": '"1"'},
        port=port,
    )


def metrics():
    return {
        name: int(v)
        for name, v in (
            line.split()
            for line in request("/metrics", admin=True).splitlines()
            if line.startswith("celestia_")
        )
    }


def smoke():
    identity = token()
    assert "Owner" == request(BASE + "/session", identity)["role"]
    assert "/assets/" in request("/", admin=True)
    request(BASE + "/session", expected=401)
    request("/metrics", expected=404)
    data = issue(identity)
    key = data["key"]
    try:
        before = metrics()
        assert request("/v1/models", key)["data"][0]["id"] == "review"
        payload = {
            "model": "review",
            "messages": [{"role": "user", "content": "synthetic"}],
        }
        assert (
            request("/v1/chat/completions", key, payload)["usage"]["total_tokens"]
            == 1200
        )
        assert "[DONE]" in request(
            "/v1/chat/completions", key, dict(payload, stream=True)
        )
        meta = {
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {},
        }
        tool = {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "_meta": meta,
                "name": "github__read_pr",
                "arguments": {"pr": 7},
            },
        }
        assert "result" in request("/mcp/github", key, tool)
        task = {
            "agent_id": "review",
            "input": {
                "messageId": "m1",
                "role": "ROLE_USER",
                "parts": [{"text": "review"}],
            },
        }
        headers = {"Idempotency-Key": str(uuid.uuid4())}
        created = request("/api/v1/tasks", key, task, 202, headers)
        assert (
            request("/api/v1/tasks/" + created["task_id"] + "/cancel", key, {})["state"]
            == "canceled"
        )
        after = metrics()
        for name, increment in [
            ("model_calls", 2),
            ("tool_reads", 1),
            ("agent_dispatches", 1),
        ]:
            metric = "celestia_" + name + "_total"
            assert after[metric] - before[metric] == increment
    finally:
        revoke(identity, data["id"])
    request("/v1/models", key, expected=401)
    print(
        "Single host: scoped session, keys, JSON, SSE, MCP, task cancellation and metrics passed"
    )


if __name__ == "__main__":
    smoke()
