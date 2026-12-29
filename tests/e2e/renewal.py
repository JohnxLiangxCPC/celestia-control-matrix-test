"""Exercise live authorization between publication and the first scheduled poll."""

from cluster import CONTROL, LLM, CHAT, sql, token, eventually, ready
from single import BASE, issue, request, revoke
import uuid


def run():
    eventually(ready)
    identity = token()
    grant = issue(identity, port=CONTROL[0])
    kid = str(uuid.UUID(grant["id"]))
    try:
        current = request(BASE + "/current", identity, port=CONTROL[0])
        old = current["revision"]
        reply = request(
            BASE + f"/revisions/{old+1}/publish",
            identity,
            {"reason": "synthetic renewal", "confirm": True, "draft": current["draft"]},
            headers={"If-Match": f'"{old}"'},
            port=CONTROL[1],
        )
        assert reply["revision"] == old + 1
        for port in LLM:
            request("/v1/chat/completions", grant["key"], CHAT, port=port)
        assert (
            sql(
                f"SELECT count(*) FROM celestia.reservations WHERE key_id='{kid}' AND state='posted'"
            )
            == "2"
        )
        eventually(
            lambda: request(
                BASE + f"/revisions/{old+1}/status", identity, port=CONTROL[0]
            )["applied"]
        )
    finally:
        revoke(identity, grant["id"], port=CONTROL[1])
    print("Two immediate renewal requests, exactly two postings")


if __name__ == "__main__":
    run()
