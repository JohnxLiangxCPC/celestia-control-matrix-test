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


if __name__ == "__main__":
    check_samples()
    for name in ("public", "admin", "internal"):
        doc = yaml.safe_load((SPEC / "openapi" / f"{name}.yaml").read_text())
        check_refs(doc["paths"])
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
