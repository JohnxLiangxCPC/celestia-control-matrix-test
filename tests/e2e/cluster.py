"""Exercise the local eight-container synthetic deployment only."""

import json
import subprocess
import time
import uuid
from single import request, issue, revoke, BASE

CONTROL = (18101, 18102)
LLM = (18201, 18202)
MCP = (18301, 18302)
AGENT = (18401, 18402)
CHAT = {"model": "review", "messages": [{"role": "user", "content": "synthetic"}]}
TOOL = {
    "jsonrpc": "2.0",
    "id": 1,
    "method": "tools/call",
    "params": {
        "_meta": {
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {},
        },
        "name": "github__read_pr",
        "arguments": {"pr": 7},
    },
}
TASK = {
    "agent_id": "review",
    "input": {"messageId": "m1", "role": "ROLE_USER", "parts": [{"text": "review"}]},
}


def token():
    return subprocess.check_output(
        ["bash", "deploy/cluster/run.sh", "token"], text=True
    ).strip()


def sql(query):
    return subprocess.check_output(
        ["bash", "deploy/cluster/run.sh", "sql"],
        input="\\pset tuples_only on\n\\pset format unaligned\n" + query + ";\n",
        text=True,
    ).strip()


def compose(*args):
    return subprocess.check_output(
        [
            "docker",
            "compose",
            "--env-file",
            "target/cluster/.env",
            "-f",
            "target/cluster/compose.yaml",
            *args,
        ],
        text=True,
    )


def eventually(check, seconds=50):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            if check():
                return
        except (OSError, AssertionError):
            pass
        time.sleep(0.5)
    raise AssertionError("Cluster state did not converge")


def ready():
    for port in CONTROL + LLM + MCP + AGENT:
        request("/readyz", port=port)
    return True


def smoke():
    eventually(ready)
    identity = token()
    revision = request(BASE + "/current", identity, port=CONTROL[0])["revision"]
    status = request(BASE + f"/revisions/{revision}/status", identity, port=CONTROL[1])
    assert status["applied"] and len(status["nodes"]) == 6
    assert (
        sql(
            "SELECT count(*) FROM celestia.node_heartbeats WHERE last_seen>now()-interval '15 seconds'"
        )
        == "6"
    )
    grant = issue(identity, port=CONTROL[0])
    key = grant["key"]
    try:
        for port in LLM:
            assert request("/v1/models", key, port=port)["data"][0]["id"] == "review"
            assert (
                request("/v1/chat/completions", key, CHAT, port=port)["usage"][
                    "total_tokens"
                ]
                == 1200
            )
        assert "[DONE]" in request(
            "/v1/chat/completions", key, dict(CHAT, stream=True), port=LLM[1]
        )
        for port in MCP:
            assert "result" in request("/mcp/github", key, TOOL, port=port)
            hidden = json.loads(json.dumps(TOOL))
            hidden["params"]["name"] = "github__merge_pr"
            request("/mcp/github", key, hidden, 403, port=port)
        headers = {"Idempotency-Key": str(uuid.uuid4())}
        task = request("/api/v1/tasks", key, TASK, 202, headers, port=AGENT[0])
        assert request("/api/v1/tasks", key, TASK, 202, headers, port=AGENT[1]) == task
        path = "/api/v1/tasks/" + task["task_id"]
        assert request(path + "/cancel", key, {}, port=AGENT[1])["state"] == "canceled"
        assert request(path, key, port=AGENT[0])["state"] == "canceled"
    finally:
        revoke(identity, grant["id"], port=CONTROL[1])
    for port in LLM:
        request("/v1/models", key, expected=401, port=port)
    eventually(
        lambda: sql("SELECT count(*) FROM celestia.outbox WHERE sent_at IS NULL") == "0"
    )
    print(
        "Cluster: eight ready listeners, six ACKs, both controls, models, tools, cross-node cancellation and revocation passed"
    )


if __name__ == "__main__":
    smoke()
