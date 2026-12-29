"""Private recovery evidence for the generated replica fixture only."""

from pathlib import Path
import hashlib
import json
import re
import subprocess
import time
import uuid
from cluster import compose, sql, eventually, ready

ROOT = Path("target/cluster")
ROLES = ("control", "agent", "mcp", "llm")
DB = [
    "docker",
    "compose",
    "--env-file",
    "target/cluster/.env",
    "-f",
    "target/cluster/compose.yaml",
    "exec",
    "-T",
    "-u",
    "postgres",
    "database",
]
RTO = 180
# Exclude mutable heartbeats, rate windows and leases. Reconcile money independently.
FINGERPRINT = """
SET search_path=celestia,pg_catalog;
SELECT json_build_object(
'charges',(SELECT count(*) FROM ledger_entries),
'unique',(SELECT count(DISTINCT reservation_id) FROM ledger_entries WHERE reason IS NULL),
'posted',(SELECT count(*) FROM reservations WHERE state='posted'),
'spent',(SELECT sum(amount)::text FROM ledger_entries),
'pending',(SELECT count(*) FROM reservations WHERE state='pending'),
'unresolved',(SELECT count(*) FROM reservations WHERE state IN ('held','dispatched')),
'revoked',(SELECT count(*) FROM api_keys WHERE revoked_at IS NOT NULL),
'revocations',(SELECT encode(sha256(convert_to(string_agg(key_id::text,',' ORDER BY key_id),'UTF8')),'hex') FROM api_keys WHERE revoked_at IS NOT NULL),
'ledger',(SELECT encode(sha256(convert_to(string_agg(reservation_id::text||amount::text,',' ORDER BY reservation_id),'UTF8')),'hex') FROM ledger_entries),
'windows',(SELECT json_agg(json_build_array(window_id,held::text,spent::text) ORDER BY window_id) FROM budget_windows),
'outbox',(SELECT count(*) FROM outbox),
'delivered',(SELECT count(*) FROM delivered_events),
'discrepancies',(SELECT count(*) FROM budget_windows b WHERE
    b.held+b.spent>b.ceiling OR
    b.held<>coalesce((SELECT sum(estimate) FROM reservations WHERE b.window_id=ANY(windows) AND state IN ('held','dispatched','pending')),0) OR
    b.spent<>coalesce((SELECT sum(amount) FROM ledger_entries JOIN reservations USING (org_id,project_id,reservation_id) WHERE b.window_id=ANY(windows)),0))
)::text;
"""


def inspect_db(name="postgres"):
    value = json.loads(
        subprocess.check_output(
            DB + ["psql", "-XAtq", "-v", "ON_ERROR_STOP=1", "-d", name],
            input=FINGERPRINT,
            text=True,
        )
    )
    assert value["charges"] == value["unique"] == value["posted"] > 0
    assert value["revoked"] > 0 and value["discrepancies"] == value["unresolved"] == 0
    assert value["outbox"] == value["delivered"]
    return value


def project():
    # Derive only our project identifier from the control container.
    container = compose("ps", "-q", "control-1").strip()
    prefix = subprocess.check_output(
        [
            "docker",
            "inspect",
            "--format",
            '{{index .Config.Labels "com.docker.compose.project"}}',
            container,
        ],
        text=True,
    ).strip()
    assert re.fullmatch("replicas-[0-9a-f]{12}", prefix)
    return prefix


def sha(path):
    with open(path, "rb") as raw:
        return hashlib.file_digest(raw, "sha256").hexdigest()


def save():
    eventually(ready)
    eventually(
        lambda: sql("SELECT count(*) FROM celestia.outbox WHERE sent_at IS NULL") == "0"
    )
    prefix = project()
    folder = ROOT / ("checkpoint-" + uuid.uuid4().hex)
    folder.mkdir(mode=0o700)
    images = {}
    for role in ROLES:
        container = compose("ps", "-q", role + "-1").strip()
        digest = subprocess.check_output(
            ["docker", "inspect", "--format", "{{.Image}}", container], text=True
        ).strip()
        ref = f"{prefix}-{role}:pin-{folder.name[-12:]}"
        subprocess.run(["docker", "tag", digest, ref], check=True)
        images[role] = {"id": digest, "ref": ref}
    state = inspect_db()
    dump = folder / "database.dump"
    with dump.open("xb") as output:
        subprocess.run(DB + ["pg_dump", "-Fc", "postgres"], stdout=output, check=True)
    assert inspect_db() == state
    paths = sorted(Path("migrations").glob("*.sql")) + [
        Path("deploy/single/seed.sql"),
        Path("tests/db/seed.sql"),
        Path("spec/fixtures/registry/draft.json"),
    ]
    data = dict(
        project=prefix,
        images=images,
        inputs={str(p): sha(p) for p in paths},
        database=sha(dump),
        state=state,
        rto_seconds=RTO,
        rpo_committed_rows=0,
    )
    (folder / "manifest.json").write_text(json.dumps(data, indent=2) + "\n")
    print(
        "Pinned four images and a verified checkpoint",
        folder.name,
        "charges",
        state["charges"],
        "pending",
        state["pending"],
    )
    return folder


def restore(folder):
    manifest = json.loads((folder / "manifest.json").read_text())
    assert manifest["project"] == project()
    assert all(sha(p) == d for p, d in manifest["inputs"].items())
    dump = folder / "database.dump"
    assert manifest["database"] == sha(dump)
    name = "restored_" + uuid.uuid4().hex
    start = time.monotonic()
    subprocess.run(DB + ["createdb", "-T", "template0", name], check=True)
    with dump.open("rb") as raw:
        subprocess.run(
            DB + ["pg_restore", "--exit-on-error", "--single-transaction", "-d", name],
            stdin=raw,
            check=True,
        )
    assert inspect_db(name) == manifest["state"]
    elapsed = time.monotonic() - start
    assert elapsed <= RTO
    print("Restore verified in %.2fs, zero checkpoint differences" % elapsed)
    return name, elapsed


if __name__ == "__main__":
    save()
