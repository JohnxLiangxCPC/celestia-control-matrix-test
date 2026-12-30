"""No-network end-to-end checks for local migration drafts."""

import copy
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
GATEWAY = sys.argv[1]
DRAFT = json.loads((ROOT / "spec/fixtures/registry/draft.json").read_text())
POLICY = {
    "inventory": {
        "scope": DRAFT["scope"],
        "rates": [["local", "mock-text", "text-v1"]],
        "secrets": ["vault://test/mock"],
        "nodes": [
            dict(
                id=node, bindings=["1.0", "2026-07-28"], adapters=["openai_compatible"]
            )
            for node in DRAFT["nodes"]
        ],
        "backends": ["review_backend", "github", "orders"],
        "destinations": ["https://orders.invalid/v1"],
    },
    "openapi": {
        "server": "orders",
        "base": "https://orders.invalid/v1",
        "get": {"/orders/{id}": "get_order"},
    },
}
DOC = {
    "openapi": "3.1.0",
    "servers": [{"url": "https://orders.invalid/v1"}],
    "paths": {
        "/orders/{id}": {
            "get": {
                "operationId": "get_order",
                "responses": {"200": {"description": "ok"}},
                "parameters": [
                    {
                        "in": "path",
                        "name": "id",
                        "required": True,
                        "schema": {"$ref": "#/components/schemas/ID"},
                    }
                ],
            },
            "delete": {"operationId": "remove_order"},
        }
    },
    "components": {"schemas": {"ID": {"type": "integer"}}},
}


def convert(kind, doc, policy=POLICY, ok=True):
    with TemporaryDirectory() as tmp:
        d = Path(tmp)
        for name, value in [("doc", doc), ("policy", policy), ("current", DRAFT)]:
            (d / name).write_text(
                value if isinstance(value, str) else json.dumps(value)
            )
        output = d / "result"
        command = [
            sys.executable,
            str(ROOT / "scripts/import_draft.py"),
            kind,
            str(d / "doc"),
            "--policy",
            str(d / "policy"),
            "--current",
            str(d / "current"),
            "--output",
            str(output),
            "--gateway",
            GATEWAY,
        ]
        result = subprocess.run(command, capture_output=True, check=False, timeout=15)
        assert (result.returncode == 0) == ok, result.stderr
        assert b"never-disclose" not in result.stderr + result.stdout
        if not ok:
            assert not output.exists()
            return
        result = {f.stem: json.loads(f.read_text()) for f in output.glob("*.json")}
        assert result["draft"]["policies"] == DRAFT["policies"]
        assert not result["report"]["published"]
        assert (
            subprocess.run(
                command, capture_output=True, check=False, timeout=15
            ).returncode
            != 0
        )
        return result


def openapi():
    result = convert("openapi", DOC)
    assert result["draft"]["tools"][-1]["name"] == "orders__get_order"
    assert len(result["operations"]) == 1
    assert result["operations"][0]["input"]["properties"]["id"] == {"type": "integer"}
    for change in [
        "path",
        "server",
        "duplicate",
        "write",
        "external",
        "type",
        "indirection",
        "schema",
        "scope",
    ]:
        doc = copy.deepcopy(DOC)
        policy = copy.deepcopy(POLICY)
        entry = doc["paths"]["/orders/{id}"]
        if change == "path":
            entry["get"]["operationId"] = "changed"
        if change == "server":
            doc["servers"][0]["url"] = "https://unknown.invalid"
        if change == "duplicate":
            entry["delete"]["operationId"] = "get_order"
        if change == "write":
            del entry["get"]
        if change == "external":
            doc["components"]["schemas"]["ID"][
                "$ref"
            ] = "https://unknown.invalid/schema"
        if change == "type":
            doc["components"]["schemas"]["ID"]["type"] = "array"
        if change == "indirection":
            entry["servers"] = []
        if change == "schema":
            doc["components"]["schemas"]["ID"]["minimum"] = 0
        if change == "scope":
            policy["inventory"]["scope"]["project_id"] = "other"
        convert("openapi", doc, policy, False)
    for bad in ["a: &attr hello\nb: *attr", "a: 1\na: 2"]:
        convert("openapi", bad, ok=False)


def litellm():
    policy = copy.deepcopy(POLICY)
    policy["inventory"]["destinations"].append("https://provider.invalid")
    policy["inventory"]["rates"].append(["approved", "demo", "tier1"])
    policy["inventory"]["secrets"].append("vault://test/approved")
    approved = dict(
        provider="approved",
        model="demo",
        alias="pro",
        base="https://provider.invalid",
        adapter="openai_compatible",
        secret_ref="vault://test/approved",
        rate_id="tier1",
        key_env="APPROVED_KEY",
    )
    policy["litellm"] = {"deployments": {"openai/demo": approved}}
    doc = """model_list:
  - model_name: pro
    litellm_params:
      api_key: os.environ/APPROVED_KEY
      api_base: https://provider.invalid
      model: openai/demo
      timeout: 17
    model_info:
      mode: chat
router_settings:
  routing_strategy: lowest-latency
  fallbacks:
    - pro: [review]
"""
    data = convert("litellm", doc, policy)
    assert data["draft"]["routes"]["pro"] == [
        dict(provider="approved", model="demo", priority=1, weight=100, rate_id="tier1")
    ]
    assert data["draft"]["fallbacks"]["pro"] == "review"
    assert (
        data["draft"]["providers"]["approved"]["secret_ref"] == "vault://test/approved"
    )
    assert "APPROVED_KEY" not in json.dumps(data)
    assert sorted(r["field"] for r in data["report"]["unsupported"]) == [
        "model_list[0].litellm_params.timeout",
        "model_list[0].model_info",
        "router_settings.routing_strategy",
    ]
    many = convert("litellm", doc.replace("[review]", "[review, review]"), policy)
    assert not many["draft"]["fallbacks"] and len(many["report"]["unsupported"]) == 4
    for wrong in [
        doc.replace("os.environ/APPROVED_KEY", "never-disclose"),
        doc.replace("APPROVED_KEY", "ANOTHER"),
        doc.replace("provider.invalid", "other.invalid"),
        doc.replace("[review]", "[pro]"),
        doc.replace("openai/demo", "openai/unknown"),
        doc + "general_settings:\n  master_key: never-disclose\n",
        doc.replace("model_name: pro", "model_name: review"),
    ]:
        convert("litellm", wrong, policy, False)
    for field in ["rates", "secrets", "destinations"]:
        invalid = copy.deepcopy(policy)
        invalid["inventory"][field].pop()
        convert("litellm", doc, invalid, False)


if __name__ == "__main__":
    openapi()
    litellm()
