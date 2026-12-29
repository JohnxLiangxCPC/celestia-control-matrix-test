"""Reject cross-domain imports, including renamed and target-specific dependencies."""
import json
import subprocess

SHARED = {"gateway-contracts", "gateway-runtime"}
ALLOWED = {"gateway-contracts": set(), "gateway-runtime": {"gateway-contracts"}}
ALLOWED["gateway"] = {"gateway-runtime"}
for domain in ("agent", "mcp", "llm", "control"):
    library = f"gateway-{domain}"
    app = "control-plane" if domain == "control" else f"{domain}-gateway"
    ALLOWED[library] = SHARED
    ALLOWED[app] = {"gateway-runtime", library}
    ALLOWED["gateway"].add(library)


def check(graph):
    if graph.keys() != ALLOWED.keys():
        raise ValueError("unexpected workspace membership")
    for package, dependencies in graph.items():
        forbidden = dependencies - ALLOWED[package]
        if forbidden:
            raise ValueError(f"{package} cannot depend on {sorted(forbidden)}")


if __name__ == "__main__":
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"]
    ))
    graph = {p["name"]: {d["name"] for d in p["dependencies"]
                         if d["name"] in ALLOWED or "path" in d}
             for p in metadata["packages"]}
    check(graph)
    for caller, callee in [("gateway-llm", "gateway-control"), ("gateway-mcp", "gateway-agent"),
                           ("gateway-contracts", "gateway-runtime")]:
        try:
            check({**graph, caller: graph[caller] | {callee}})
        except ValueError as error:
            print("Expected rejection:", error)
        else:
            raise RuntimeError("forbidden dependency accepted")
