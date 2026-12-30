"""Offline conversion of explicitly approved configuration. Requires PyYAML."""

import argparse
import copy
import json
from pathlib import Path
import re
import subprocess
import sys
from urllib.parse import urlsplit

import yaml

LIMIT = 1_048_576
VERSION = "2026-07-28"


class Rejected(ValueError):
    pass


def require(condition, reason):
    if not condition:
        raise Rejected(reason)


class Unique(yaml.SafeLoader):
    def construct_mapping(self, node, deep=False):
        names = [self.construct_object(k, deep=True) for k, _ in node.value]
        require(
            all(isinstance(k, str) for k in names) and len(set(names)) == len(names),
            "invalid or duplicate mapping key",
        )
        return super().construct_mapping(node, deep=deep)


def inspect(value):
    if isinstance(value, dict):
        for name, child in value.items():
            if name in ("$ref", "$dynamicRef", "$recursiveRef"):
                require(
                    name == "$ref"
                    and isinstance(child, str)
                    and child.startswith("#/"),
                    "external or dynamic reference",
                )
            if name.lower() != "api_key" and re.search(
                r"(?i)(?:^|[_-])(?:api[_-]?key|access[_-]?key|secret[_-]?key|password|master[_-]?key|token|credentials|authorization)$",
                name,
            ):
                raise Rejected("inline credential field")
            if name.lower() in {
                "password",
                "secret",
                "authorization",
                "access_token",
                "client_secret",
                "api-key",
                "token",
                "private_key",
                "api_base_key",
                "azure_ad_token",
                "extra_headers",
                "headers",
            }:
                raise Rejected("inline credential field")
            if name.lower() == "api_key":
                require(
                    isinstance(child, str)
                    and re.fullmatch(r"os\.environ/[A-Z_][A-Z0-9_]*", child),
                    "inline API key",
                )
            inspect(child)
    elif isinstance(value, list):
        for item in value:
            inspect(item)
    elif isinstance(value, str):
        require(
            not re.search(
                r"(?i)-----begin .*private key|bearer\s+\S+|(?:sk-|ghp_|github_pat_)[a-z0-9_-]{10,}|ct\.[\w.-]{80,}",
                value,
            ),
            "credential-like value",
        )
    else:
        require(value is None or type(value) in (bool, int, float), "non-JSON value")


def load(path):
    require(path.is_file() and not path.is_symlink(), "expected a regular local file")
    with path.open("rb") as stream:
        raw = stream.read(LIMIT + 1)
    require(len(raw) <= LIMIT, "input exceeds one MiB")
    for token in yaml.scan(raw):
        require(
            not isinstance(
                token,
                (yaml.tokens.AnchorToken, yaml.tokens.AliasToken, yaml.tokens.TagToken),
            ),
            "unsupported YAML indirection",
        )
    result = yaml.load(raw, Loader=Unique)
    require(isinstance(result, dict), "expected an object")
    inspect(result)
    json.dumps(result, allow_nan=False)
    return result


def identifier(name):
    require(
        isinstance(name, str)
        and re.fullmatch(r"[A-Za-z0-9_-]{1,60}", name)
        and "__" not in name,
        "invalid identifier",
    )
    return name


def resolve(doc, obj):
    seen = set()
    while "$ref" in obj:
        ref = obj["$ref"]
        require(
            len(obj) == 1 and ref not in seen and len(seen) < 12,
            "invalid local reference",
        )
        seen.add(ref)
        obj = doc
        for part in ref[2:].split("/"):
            obj = obj[part.replace("~1", "/").replace("~0", "~")]
        require(isinstance(obj, dict), "invalid local target")
    return obj


def parameters(doc, path, entries):
    props = {}
    required = []
    locations = []
    for raw in entries:
        p = resolve(doc, raw)
        name = identifier(p["name"])
        where = p["in"]
        require(
            name not in props and where in ("path", "query"),
            "duplicate or unsupported parameter",
        )
        require(
            set(p) <= {"name", "in", "description", "required", "schema"}
            and isinstance(p.get("required", False), bool),
            "unsupported parameter fields",
        )
        if where == "path":
            require(p.get("required") is True, "optional path parameter")
        schema = resolve(doc, p["schema"])
        require(
            set(schema) == {"type"}
            and schema["type"] in ("integer", "string", "boolean"),
            "unsupported schema",
        )
        props[name] = schema
        if p.get("required"):
            required.append(name)
        locations.append({"name": name, "in": where})
    tokens = re.findall(r"{([^{}]+)}", path)
    require(
        sorted(tokens) == sorted(p["name"] for p in locations if p["in"] == "path"),
        "path parameter mismatch",
    )
    return locations, {
        "type": "object",
        "properties": props,
        "required": required,
        "additionalProperties": False,
    }


def endpoint(url):
    parts = urlsplit(url)
    require(
        parts.scheme == "https"
        and parts.hostname
        and not any(c in url for c in "@?#%\\")
        and re.fullmatch(
            r"https://[A-Za-z0-9.-]+(?::[0-9]+)?(?:/[A-Za-z0-9_.-]+)*", url
        )
        and all(p not in (".", "..") for p in parts.path.split("/")),
        "unsafe destination",
    )
    require(parts.port is None or parts.port > 0, "invalid port")
    return url


def openapi(doc, policy, draft):
    require(
        str(doc["openapi"]).startswith(("3.0.", "3.1.")), "unsupported OpenAPI version"
    )
    require(
        len(doc["servers"]) == 1 and not doc.get("security"),
        "ambiguous or credentialed server",
    )
    url = endpoint(doc["servers"][0]["url"])
    selection = policy["openapi"]
    require(
        url == selection["base"] and url in policy["inventory"]["destinations"],
        "destination not approved",
    )
    server = identifier(selection["server"])
    approved = selection["get"]
    require(isinstance(approved, dict) and approved, "missing approved GET paths")
    names = {t["name"] for t in draft["tools"]}
    seen = set()
    for item in doc["paths"].values():
        for method, entry in item.items():
            if (
                method
                in {"get", "put", "post", "delete", "patch", "options", "head", "trace"}
                and "operationId" in entry
            ):
                name = entry["operationId"]
                require(name not in seen, "duplicate operation ID")
                seen.add(name)
    reads = []
    for path, wanted in approved.items():
        require(
            re.fullmatch(r"(?:/(?:[a-zA-Z0-9_.-]+|\{[a-zA-Z0-9_-]+\}))+", path)
            and not any(p in (".", "..") for p in path.split("/")),
            "unsafe operation path",
        )
        item = doc["paths"][path]
        require("servers" not in item and "$ref" not in item, "indirect path")
        op = item["get"]
        require(
            set(op)
            <= {
                "operationId",
                "parameters",
                "description",
                "summary",
                "responses",
                "tags",
            }
            and op.get("responses"),
            "unsupported operation fields",
        )
        operation = identifier(op["operationId"])
        name = f"{server}__{operation}"
        require(
            operation == wanted and name not in names, "unapproved or duplicate tool"
        )
        names.add(name)
        locations, schema = parameters(
            doc, path, item.get("parameters", []) + op.get("parameters", [])
        )
        reads.append(
            dict(
                server=server,
                operation=operation,
                method="GET",
                destination=url,
                path=path,
                parameters=locations,
                input=schema,
            )
        )
        draft["tools"].append({"name": name, "backend": server, "version": VERSION})
    return reads, []


def differences(report, location, value, supported):
    require(isinstance(value, dict), "expected a settings object")
    for name in sorted(set(value) - set(supported)):
        require(re.fullmatch(r"[A-Za-z0-9_.-]{1,80}", name), "unsafe setting name")
        report.append(
            {"field": location + name, "reason": "unsupported setting omitted"}
        )


def litellm(doc, policy, draft):
    report = []
    differences(report, "", doc, {"model_list", "router_settings", "litellm_settings"})
    approved = policy["litellm"]["deployments"]
    inventory = policy["inventory"]
    require(
        isinstance(doc["model_list"], list) and doc["model_list"], "empty model list"
    )
    initial = set(draft["routes"])
    additions = set()
    for index, entry in enumerate(doc["model_list"]):
        location = f"model_list[{index}]."
        differences(report, location, entry, {"model_name", "litellm_params"})
        alias = identifier(entry["model_name"])
        require(alias not in initial, "cannot overwrite an existing alias")
        params = entry["litellm_params"]
        differences(
            report,
            location + "litellm_params.",
            params,
            {"api_base", "api_key", "model"},
        )
        model = params["model"]
        require(model in approved, "missing approved model mapping")
        mapping = approved[model]
        require(mapping["alias"] == alias, "unapproved alias")
        require(
            set(mapping)
            <= {
                "alias",
                "provider",
                "adapter",
                "secret_ref",
                "key_env",
                "rate_id",
                "base",
                "model",
                "priority",
                "weight",
            },
            "unknown approval setting",
        )
        provider = identifier(mapping["provider"])
        adapter = mapping["adapter"]
        require(
            adapter in ("openai_compatible", "anthropic", "gemini"),
            "unsupported adapter",
        )
        secret = mapping["secret_ref"]
        require(
            re.fullmatch(r"vault://[a-zA-Z0-9_./-]+", secret)
            and secret in inventory["secrets"]
            and ".." not in secret,
            "missing credential reference",
        )
        require(
            params["api_key"] == "os.environ/" + mapping["key_env"],
            "mismatched credential reference",
        )
        base = endpoint(mapping["base"])
        require(
            base in inventory["destinations"] and params.get("api_base", base) == base,
            "unapproved provider destination",
        )
        target = mapping["model"]
        require(
            isinstance(target, str)
            and re.fullmatch(r"[A-Za-z0-9._/-]{1,160}", target)
            and ".." not in target,
            "invalid target model",
        )
        rate = mapping["rate_id"]
        require(
            rate and [provider, target, rate] in inventory["rates"],
            "missing approved price version",
        )
        binding = {"adapter": adapter, "secret_ref": secret}
        require(
            draft["providers"].setdefault(provider, binding) == binding,
            "conflicting provider mapping",
        )
        require((alias, provider, target) not in additions, "duplicate deployment")
        additions.add((alias, provider, target))
        require(
            all(
                type(mapping.get(field, 1)) is int
                and 1 <= mapping.get(field, 1) <= 65535
                for field in ("priority", "weight")
            ),
            "invalid routing priority or weight",
        )
        draft["routes"].setdefault(alias, []).append(
            {
                "provider": provider,
                "model": target,
                "rate_id": rate,
                "priority": mapping.get("priority", 1),
                "weight": mapping.get("weight", 100),
            }
        )
    seen = set()
    for section in ("router_settings", "litellm_settings"):
        settings = doc.get(section, {})
        differences(report, section + ".", settings, {"fallbacks"})
        fallbacks = settings.get("fallbacks", [])
        require(isinstance(fallbacks, list), "unsupported fallback declaration")
        for index, pair in enumerate(fallbacks):
            require(isinstance(pair, dict) and len(pair) == 1, "ambiguous fallback")
            source, targets = next(iter(pair.items()))
            require(
                source in draft["routes"]
                and source not in initial
                and source not in seen,
                "unknown or duplicate fallback source",
            )
            seen.add(source)
            require(
                isinstance(targets, list)
                and all(t in draft["routes"] for t in targets),
                "unknown fallback target",
            )
            if len(targets) != 1:
                report.append(
                    {
                        "field": f"{section}.fallbacks[{index}]",
                        "reason": "only single-target fallback mappings are supported",
                    }
                )
                continue
            draft["fallbacks"][source] = targets[0]
    return [], report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kind", choices=["openapi", "litellm"])
    parser.add_argument("source", type=Path)
    parser.add_argument("--current", type=Path, required=True)
    parser.add_argument("--policy", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--gateway", type=Path, default=Path("target/debug/gateway"))
    args = parser.parse_args()
    try:
        current = load(args.current)
        policy = load(args.policy)
        draft = copy.deepcopy(current)
        converter = openapi if args.kind == "openapi" else litellm
        reads, unsupported = converter(load(args.source), policy, draft)
        require(current["policies"] == draft["policies"], "permission change")
        bundle = dict(draft=draft, reads=reads, inventory=policy["inventory"])
        require(
            len(json.dumps(draft).encode()) < 250_000,
            "draft exceeds management body limit",
        )
        encoded = json.dumps(bundle, allow_nan=False).encode()
        result = subprocess.run(
            [str(args.gateway.resolve()), "check-import"],
            input=encoded,
            timeout=10,
            check=False,
        )
        require(result.returncode == 0, "registry validation failed")
        args.output.mkdir(mode=0o700)
        documents = {
            "draft": draft,
            "operations": reads,
            "report": {
                "unsupported": unsupported,
                "added_tools": len(reads),
                "added_aliases": sorted(set(draft["routes"]) - set(current["routes"])),
                "added_fallbacks": sorted(
                    set(draft["fallbacks"]) - set(current["fallbacks"])
                ),
                "published": False,
            },
        }
        for name, doc in documents.items():
            with (args.output / (name + ".json")).open("x", encoding="utf-8") as f:
                json.dump(doc, f, ensure_ascii=False, indent=2, allow_nan=False)
                f.write("\n")
        print("Validated local draft. Review the report before publication.")
    except Rejected as exc:
        print(f"Import rejected ({exc})", file=sys.stderr)
        return 1
    except (
        OSError,
        ValueError,
        TypeError,
        KeyError,
        AttributeError,
        IndexError,
        RecursionError,
        yaml.YAMLError,
        subprocess.SubprocessError,
    ):
        print(
            "Import rejected. Check local files, approved mappings and the inventory.",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
