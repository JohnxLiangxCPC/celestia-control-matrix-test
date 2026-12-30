"""Validate the checked-in wire examples against the matching JSON Schemas."""
import json
from pathlib import Path

import yaml
from jsonschema import Draft202012Validator

SPEC = Path(__file__).resolve().parents[1] / "spec"


def check_samples():
    for path in sorted((SPEC / "schemas").glob("*.json")):
        schema = json.loads(path.read_text())
        Draft202012Validator.check_schema(schema)
        validator = Draft202012Validator(schema)
        sample = json.loads((SPEC / "fixtures/contracts" / path.name).read_text())
        validator.validate(sample)
        for key in schema["required"]:
            reduced = sample.copy()
            del reduced[key]
            if validator.is_valid(reduced):
                raise ValueError(f"{path} accepted missing {key}")
        if "schema_version" in sample and validator.is_valid(dict(sample, schema_version=2)):
            raise ValueError(f"{path} accepted unsupported version")
        print(f"{path.stem} positive and negative examples passed")


def check_refs(value):
    if isinstance(value, dict):
        if "$ref" in value:
            path = (SPEC / "openapi" / value["$ref"]).resolve()
            if path.parent != SPEC / "schemas" or not path.is_file():
                raise ValueError(value["$ref"])
        for child in value.values():
            check_refs(child)
    elif isinstance(value, list):
        for child in value:
            check_refs(child)


def check_responses(paths):
    create = paths["/v1/responses"]["post"]
    request = create["requestBody"]["content"]["application/json"]["schema"]
    job = paths["/v1/responses/{id}"]
    cancel = paths["/v1/responses/{id}/cancel"]["post"]
    for endpoint in (create, job["get"], cancel):
        if endpoint.get("security") != [{"projectKey": []}]:
            raise ValueError("missing Responses project key")

    def examples(schema, valid, invalid):
        Draft202012Validator.check_schema(schema)
        validator = Draft202012Validator(schema)
        for sample in valid:
            validator.validate(sample)
        for sample in invalid:
            if validator.is_valid(sample):
                raise ValueError("Responses contract accepted an unsupported example")

    base = dict(model="review", input="hello")
    ref = "resp_job-1"
    background = dict(base, store=True, background=True)
    remote = dict(
        type="mcp",
        server_label="review",
        server_url="https://read.invalid/mcp",
        allowed_tools=["read"],
        require_approval="always",
    )
    hosted = dict(type="web_search")
    examples(
        request,
        [
            base,
            dict(base, store=True, stream=True),
            dict(base, previous_response_id=ref),
            background,
            dict(base, store=True, tools=[remote]),
            dict(base, tools=[hosted]),
            dict(base, tools=[dict(type="file_search", vector_store_ids=["vs_demo"])]),
            dict(base, tools=[dict(type="code_interpreter", container="cntr_demo")]),
            dict(
                base,
                tools=[
                    dict(type="function", name="read", parameters={"type": "object"})
                ],
                parallel_tool_calls=True,
            ),
        ],
        [
            dict(base, previous_response_id="unknown"),
            dict(base, background=True),
            dict(background, stream=True),
            dict(base, tools=[remote]),
            dict(base, store=True, tools=[dict(remote, require_approval="never")]),
            dict(base, tools=[hosted], stream=True),
            dict(base, tools=[hosted], store=True),
            dict(base, tools=[hosted], previous_response_id=ref),
            dict(base, tools=[hosted, hosted]),
            dict(base, tools=[dict(type="file_search", vector_store_ids=[])]),
            dict(base, tools=[dict(type="code_interpreter", container="auto")]),
        ],
    )
    examples(job["parameters"][0]["schema"], [ref], ["resp_", "resp_bad/path"])
    pending = dict(
        id=ref,
        object="response",
        model="review",
        output=[],
        status="queued",
        usage=None,
    )
    done = dict(pending, status="completed")
    for endpoint in (create, job["get"], cancel):
        output = endpoint["responses"]["200"]["content"]["application/json"]["schema"]
        examples(
            output,
            [
                pending,
                dict(pending, status="cancelled"),
                dict(done, usage=dict(input_tokens=2, output_tokens=3, total_tokens=5)),
            ],
            [done, dict(pending, status="unknown")],
        )
    print("Responses storage, background, tool and terminal usage examples passed")


if __name__ == "__main__":
    check_samples()
    for name in ("public", "admin", "internal"):
        doc = yaml.safe_load((SPEC / "openapi" / f"{name}.yaml").read_text())
        check_refs(doc["paths"])
        if name == "public":
            check_responses(doc["paths"])
    # This project has no previous release. Reuse the immutable synthetic v1 samples.
    from hashlib import sha256

    def verify_sample(data, expected):
        if sha256(data).hexdigest() != expected:
            raise ValueError("synthetic baseline changed")

    for line in (SPEC / "compat/synthetic-v1.sha256").read_text().splitlines():
        digest, relative = line.split()
        data = (SPEC.parent / relative).read_bytes()
        json.loads(data)
        verify_sample(data, digest)
        try:
            verify_sample(data + b"!", digest)
        except ValueError:
            continue
        raise RuntimeError("modified fixture accepted")
    print("Synthetic v1 compatibility samples verified (no prior release)")
