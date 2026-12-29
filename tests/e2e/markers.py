"""Check generated credentials, prompt and tool canaries without printing them."""

import json
import secrets
import subprocess
from review_http import sql
from single import BASE, issue, request, revoke, token


def scan():
    identity = token()
    grant = issue(identity)
    key = grant["key"]
    prompt = "private-" + secrets.token_hex(18)
    argument = secrets.randbelow(10**14) + 10**14
    try:
        payload = {"model": "review", "messages": [{"role": "user", "content": prompt}]}
        request("/v1/chat/completions", key, payload)
        request("/v1/chat/completions", prompt, payload, 401)
        call = {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "_meta": {
                    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                    "io.modelcontextprotocol/clientCapabilities": {},
                },
                "name": "github__read_pr",
                "arguments": {"pr": argument},
            },
        }
        tool = request("/mcp/github", key, call)
        output = tool["result"]["content"][0]["text"]
        request(
            BASE + "/keys/" + grant["id"] + "/revoke",
            identity,
            {"reason": key, "confirm": True},
            422,
            {"If-Match": '"1"'},
        )
    finally:
        revoke(identity, grant["id"])
    markers = (
        key,
        identity,
        prompt,
        str(argument),
        output,
        "Updates the documentation",
    )
    observations = {
        "service logs": subprocess.check_output(
            ["bash", "deploy/single/run.sh", "logs"], text=True
        ),
        "metrics": request("/metrics", admin=True),
        "keys": json.dumps(request(BASE + "/keys", identity)),
    }
    for table in ("audit_events", "task_traces", "outbox", "operations"):
        observations[table] = sql(f"SELECT row_to_json(t) FROM celestia.{table} t")
    for source, text in observations.items():
        if any(marker in text for marker in markers):
            raise AssertionError("Sensitive marker in " + source)
    print(
        "No injected markers in logs, metrics, key lists, audits, traces, outbox or operations"
    )


if __name__ == "__main__":
    scan()
