"""Fenced same-host cold standby for an isolated, quiescent fixture."""

import json
import subprocess
import time
import uuid
from backup import DB, ROOT, save, restore, inspect_db
from cluster import CONTROL, LLM, CHAT, compose, ready, token, eventually
from single import request, issue, revoke


def activate(suffix):
    (ROOT / "active-volume").write_text(suffix + "\n")
    subprocess.run(["bash", "deploy/cluster/run.sh", "config"], check=True)
    compose("up", "-d", "--no-deps", "--force-recreate", "--wait", "database")


def run():
    identity = token()
    revoked = issue(identity, port=CONTROL[1])
    revoke(identity, revoked["id"], port=CONTROL[0])
    good = issue(identity, port=CONTROL[0])
    checkpoint = save()
    restore(checkpoint)
    manifest = json.loads((checkpoint / "manifest.json").read_text())
    suffix = uuid.uuid4().hex
    volume = manifest["project"] + "_standby_" + suffix
    image = json.loads((ROOT / "compose.yaml").read_text())["services"]["database"][
        "image"
    ]
    assert image.startswith("postgres:17-alpine@sha256:")
    # Keep the old volume fenced. Never mount its files into a running second server.
    subprocess.run(
        [
            "docker",
            "volume",
            "create",
            "--label",
            "celestia.fixture=" + manifest["project"],
            volume,
        ],
        check=True,
        stdout=subprocess.DEVNULL,
    )
    with subprocess.Popen(
        DB + ["pg_basebackup", "-Ft", "-X", "fetch", "-c", "fast", "-D", "-"],
        stdout=subprocess.PIPE,
    ) as backup:
        subprocess.run(
            [
                "docker",
                "run",
                "--rm",
                "-i",
                "--network",
                "none",
                "-v",
                volume + ":/standby",
                "--entrypoint",
                "sh",
                image,
                "-ec",
                "cd /standby && tar xf - && chown -R postgres:postgres . && chmod 700 .",
            ],
            stdin=backup.stdout,
            check=True,
        )
        assert backup.wait() == 0
    assert inspect_db() == manifest["state"]
    start = time.monotonic()
    compose("stop", "database")
    # Wait for an actual negative readiness probe before exercising the request.
    eventually(lambda: request("/readyz", expected=(200, 503), port=LLM[0]) == 503, 40)
    request("/v1/chat/completions", good["key"], CHAT, 503, port=LLM[0])
    activate(suffix)
    eventually(ready, 120)
    assert inspect_db() == manifest["state"]
    for port in LLM:
        request("/v1/models", revoked["key"], expected=401, port=port)
        request("/v1/models", good["key"], port=port)
    elapsed = time.monotonic() - start
    assert elapsed <= 120
    request("/v1/chat/completions", good["key"], CHAT, port=LLM[1])
    revoke(identity, good["id"], port=CONTROL[1])
    print(
        "Fenced cold standby verified in %.2fs, no checkpoint loss, revocation enforced and writes resumed"
        % elapsed
    )


if __name__ == "__main__":
    run()
