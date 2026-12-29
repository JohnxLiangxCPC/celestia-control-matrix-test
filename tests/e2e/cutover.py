"""Direct a small share of isolated requests to a canary, halt, then restore."""

import json
import os
import time
import uuid
from backup import save, inspect_db
from cluster import CONTROL, LLM, CHAT, compose, sql, token, eventually
from mixed import image, replace, revise
from single import BASE, issue, request, revoke


def posted(key_id):
    kid = str(uuid.UUID(key_id))
    return sql(
        f"""SELECT count(*)||'|'||count(DISTINCT reservation_id)||'|'||coalesce(sum(amount),0)::numeric(18,4)
        FROM celestia.reservations JOIN celestia.ledger_entries USING(org_id,project_id,reservation_id)
        WHERE key_id='{kid}' AND state='posted'"""
    )


def send(key, port):
    response = request("/v1/chat/completions", key, CHAT, port=port)
    assert response["usage"]["total_tokens"] == 1200


def run():
    if os.environ.get("CELESTIA_CUTOVER") != "1":
        raise SystemExit("Use an isolated rehearsal stack with CELESTIA_CUTOVER=1")
    checkpoint = save()
    manifest = json.loads((checkpoint / "manifest.json").read_text())
    pin = manifest["images"]["llm"]
    identity = token()
    grant = issue(identity, port=CONTROL[0])
    current = request(BASE + "/current", identity, port=CONTROL[1])
    old = current["revision"]
    new = None
    revoked = False
    try:
        replace(manifest["project"] + "-llm:conditional")
        assert image("llm-1") != pin["id"] == image("llm-2")
        new = revise(identity, old, "publish", old + 1, current["draft"])
        for n in range(20):
            send(grant["key"], LLM[0] if n == 9 else LLM[1])
            time.sleep(0.25)
        assert posted(grant["id"]) == "20|20|0.0720"
        print("Canary received 1 of 20 requests. All 20 postings unique.")
        # Simulate an operator halt without manufacturing a bad ledger entry.
        start = time.monotonic()
        compose("stop", "llm-1")
        assert not compose("ps", "--status", "running", "-q", "llm-1").strip()
        assert posted(grant["id"]) == "20|20|0.0720"
        send(grant["key"], LLM[1])
        assert posted(grant["id"]) == "21|21|0.0756"
        revoke(identity, grant["id"], port=CONTROL[1])
        revoked = True
        request("/v1/models", grant["key"], expected=401, port=LLM[1])
    finally:
        if not revoked:
            revoke(identity, grant["id"], port=CONTROL[1])
        replace(pin["ref"])
        assert image("llm-1") == pin["id"]
        if new is not None:
            revise(identity, new, "rollback", old)
    for port in LLM:
        request("/v1/models", grant["key"], expected=401, port=port)
    after = issue(identity, port=CONTROL[0])
    try:
        for port in LLM:
            send(after["key"], port)
        assert posted(after["id"]) == "2|2|0.0072"
    finally:
        revoke(identity, after["id"], port=CONTROL[1])
    eventually(
        lambda: sql("SELECT count(*) FROM celestia.outbox WHERE sent_at IS NULL") == "0"
    )
    assert inspect_db()["charges"] == manifest["state"]["charges"] + 23
    elapsed = time.monotonic() - start
    assert elapsed < 120
    print(
        "Operator halt, isolation, pinned rollback and revocations verified in %.2fs"
        % elapsed
    )


if __name__ == "__main__":
    run()
