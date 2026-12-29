"""Fail closed during isolated partitions, recover abandoned streams and drain a backlog."""

import subprocess
import time
from admission import open_stream
from backup import project
from cluster import LLM, CONTROL, CHAT, compose, sql, token, eventually, ready
from single import request, issue, revoke


def count():
    return int(sql("SELECT count(*) FROM celestia.reservations"))


def partition(key):
    network = project() + "_mesh"
    isolated = []
    before = count()
    try:
        for index in [1, 2]:
            container = compose("ps", "-q", f"control-{index}").strip()
            subprocess.run(
                ["docker", "network", "disconnect", network, container], check=True
            )
            isolated.append((container, index))
        for port in LLM:
            request("/v1/chat/completions", key, CHAT, 503, port=port)
        assert count() == before
    finally:
        start = time.monotonic()
        for container, index in isolated:
            subprocess.run(
                [
                    "docker",
                    "network",
                    "connect",
                    "--alias",
                    f"control-{index}",
                    network,
                    container,
                ],
                check=True,
            )
        eventually(ready, 120)
    print(
        "Partition denied dispatch. Readiness returned in %.2fs"
        % (time.monotonic() - start)
    )


def backlog():
    # Hold the recovery lease to prevent racing the injected backlog.
    waiting = "SELECT count(*) FROM celestia.outbox WHERE sent_at IS NULL"
    eventually(lambda: sql(waiting) == "0")
    original = int(sql("SELECT count(*) FROM celestia.delivered_events"))
    try:
        sql(
            """UPDATE celestia.job_leases SET node_id='drill',expires_at=now()+interval '60 seconds' WHERE job='recovery';
        INSERT INTO celestia.outbox(org_id,project_id,kind,payload)
        SELECT p.org_id,p.project_id,'drill.event','{}'::jsonb FROM celestia.projects p
        CROSS JOIN generate_series(1,600) WHERE p.org_id='aaaaaaaa-0000-0000-0000-000000000000'"""
        )
        assert sql(waiting) == "600"
    finally:
        sql("UPDATE celestia.job_leases SET expires_at=now() WHERE node_id='drill'")
    start = time.monotonic()
    eventually(lambda: sql(waiting) == "0", 120)
    assert int(sql("SELECT count(*) FROM celestia.delivered_events")) == original + 600
    # Lose the acknowledgement after delivery and requeue the same IDs.
    sql(
        "UPDATE celestia.outbox SET sent_at=NULL WHERE event_id IN (SELECT event_id FROM celestia.outbox WHERE kind='drill.event' ORDER BY created_at DESC LIMIT 100)"
    )
    eventually(lambda: sql(waiting) == "0", 120)
    assert int(sql("SELECT count(*) FROM celestia.delivered_events")) == original + 600
    print(
        "600 events and 100 redeliveries recovered in %.2fs without duplication"
        % (time.monotonic() - start)
    )


def run():
    eventually(ready)
    identity = token()
    grant = issue(identity, port=CONTROL[0])
    try:
        partition(grant["key"])
        before = int(
            sql("SELECT count(*) FROM celestia.reservations WHERE state='pending'")
        )
        open_stream(grant["key"]).close()
        eventually(
            lambda: int(
                sql("SELECT count(*) FROM celestia.reservations WHERE state='pending'")
            )
            == before + 1
        )
        backlog()
    finally:
        revoke(identity, grant["id"], port=CONTROL[1])


if __name__ == "__main__":
    run()
