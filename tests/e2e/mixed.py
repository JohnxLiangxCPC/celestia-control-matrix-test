"""Install one conditional reader alongside a full-snapshot reader and roll it back."""

import json
import subprocess
import time
from backup import DB, save
from cluster import CONTROL, LLM, CHAT, compose, eventually, ready, token
from single import issue, request, revoke, BASE


def image(node):
    return subprocess.check_output(
        [
            "docker",
            "inspect",
            "--format",
            "{{.Image}}",
            compose("ps", "-q", node).strip(),
        ],
        text=True,
    ).strip()


def replace(ref):
    override = {"services": {"llm-1": {"image": ref}}}
    subprocess.run(
        DB[:6]
        + ["-f", "-", "up", "-d", "--no-deps", "--force-recreate", "--wait", "llm-1"],
        input=json.dumps(override),
        text=True,
        check=True,
    )
    eventually(ready)


def revise(identity, old, action, version, draft=None):
    data = dict(reason="synthetic mixed reader drill", confirm=True)
    if draft:
        data["draft"] = draft
    reply = request(
        BASE + f"/revisions/{version}/{action}",
        identity,
        data,
        headers={"If-Match": f'"{old}"'},
        port=CONTROL[0],
    )
    new = reply["revision"]
    assert new == old + 1

    def applied():
        status = request(BASE + f"/revisions/{new}/status", identity, port=CONTROL[1])
        return status["applied"] and len(status["nodes"]) == 6

    eventually(applied)
    return new


def run():
    checkpoint = save()
    manifest = json.loads((checkpoint / "manifest.json").read_text())
    pin = manifest["images"]["llm"]
    identity = token()
    grant = issue(identity, port=CONTROL[0])
    try:
        replace(manifest["project"] + "-llm:conditional")
        assert image("llm-1") != pin["id"] == image("llm-2")
        # Wait through an unchanged poll and a 304 before publishing.
        time.sleep(6)
        eventually(ready)
        current = request(BASE + "/current", identity, port=CONTROL[0])
        old = current["revision"]
        new = revise(identity, old, "publish", old + 1, current["draft"])
        for port in LLM:
            request("/v1/chat/completions", grant["key"], CHAT, port=port)
        revoke(identity, grant["id"], port=CONTROL[1])
        revise(identity, new, "rollback", old)
    finally:
        replace(pin["ref"])
        assert image("llm-1") == pin["id"]
    for port in LLM:
        request("/v1/models", grant["key"], expected=401, port=port)
    print("Mixed reader binaries, six ACKs, rollback and revocation passed")


if __name__ == "__main__":
    run()
