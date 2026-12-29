"""Synthetic external runtime. Every privileged action goes back to the gateway."""
import json
import sys


def receive():
    return json.loads(sys.stdin.readline())


def callback(task, audience, resource, payload):
    request = {
        "task": task["id"],
        "trace": task["trace"],
        "credential": task["credentials"][audience],
        "audience": audience,
        "resource": resource,
        "payload": payload,
    }
    print(json.dumps(request), flush=True)
    return receive()


def main():
    task = receive()
    pr = callback(task, "tools", "github__read_pr", {"pr": task["pr"]})
    summary = callback(task, "models", "review-fast", {
        "model": "review-fast",
        "messages": [{"role": "user", "content": pr["text"]}],
        "stream": True,
    })
    denial = callback(task, "tools", "github__merge_pr", {"pr": task["pr"]})
    if denial.get("status") != 403:
        raise RuntimeError("merge should have been denied")
    print(json.dumps({"summary": summary["text"], "status": "completed"}), flush=True)


if __name__ == "__main__":
    main()
