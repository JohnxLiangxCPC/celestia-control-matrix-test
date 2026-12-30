"""A TLS origin plus a black-box API client. Both listeners stay on loopback."""

from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import base64
import hashlib
from urllib.parse import parse_qs
import asyncio
import json
import os
from pathlib import Path
import secrets
import ssl
import time
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener

calls = []
connections = []
jobs = {}
operations = []
deliveries = []
usage = {
    "prompt_tokens": 10,
    "prompt_tokens_details": {"cached_tokens": 2},
    "completion_tokens": 3,
    "total_tokens": 13,
}


def reply(items=None):
    return dict(
        id="resp_local",
        object="response",
        created_at=1,
        model="mock-text",
        status="completed",
        error=None,
        incomplete_details=None,
        instructions=None,
        parallel_tool_calls=True,
        tool_choice="auto",
        tools=[],
        output=(
            items
            if items is not None
            else [
                dict(
                    type="message",
                    id="msg_1",
                    role="assistant",
                    status="completed",
                    content=[dict(type="output_text", text="ready", annotations=[])],
                )
            ]
        ),
        usage=dict(
            input_tokens=10,
            input_tokens_details=dict(cached_tokens=2),
            output_tokens=3,
            output_tokens_details=dict(reasoning_tokens=0),
            total_tokens=13,
        ),
    )


def b64(payload):
    return base64.urlsafe_b64encode(payload).decode().rstrip("=")


def token_piece(values):
    return b64(json.dumps(values, separators=(",", ":")).encode())


class Origin(BaseHTTPRequestHandler):
    signing = 0
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True

    def setup(self):
        super().setup()
        self.connection_id = object()

    def token(self):
        body = parse_qs(self.rfile.read(int(self.headers["Content-Length"])).decode())
        assert body["client_secret"] == [secret] and body["client_id"] == ["client"]
        assert body["redirect_uri"] == ["https://dashboard.invalid/auth/callback"]
        kind, nonce, challenge = body["code"][0].split(".")
        assert challenge == b64(
            hashlib.sha256(body["code_verifier"][0].encode()).digest()
        )
        Origin.signing = int(kind == "rotate")
        current = int(time.time())
        claims = dict(
            iss=f"https://127.0.0.1:{server.server_port}",
            sub="missing" if kind == "unknown" else "developer",
            aud="client",
            iat=current - 5,
            exp=current + (-1 if kind == "expired" else 180),
            role="auditor",
            nonce="fake" if kind == "wrongnonce" else nonce,
        )
        data = (
            token_piece(dict(alg="RS256", kid="idp", typ="JWT"))
            + "."
            + token_piece(claims)
        )
        selected = 1 if kind == "signature" else Origin.signing
        signature = subprocess.check_output(
            ["openssl", "dgst", "-sha256", "-sign", signers[selected]],
            input=data.encode(),
        )
        self.send_response(200)
        self.send_json(dict(id_token=data + "." + b64(signature)))

    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path == "/keys":
            modulus = (
                subprocess.check_output(
                    [
                        "openssl",
                        "rsa",
                        "-in",
                        signers[Origin.signing],
                        "-modulus",
                        "-noout",
                    ]
                )
                .decode()
                .split("=")[1]
            )
            self.send_response(200)
            self.send_json(
                dict(
                    keys=[
                        dict(
                            kty="RSA",
                            use="sig",
                            kid="idp",
                            alg="RS256",
                            n=b64(bytes.fromhex(modulus)),
                            e="AQAB",
                        )
                    ]
                )
            )
            return
        assert self.headers["Authorization"] == "Bearer " + secret
        assert self.path.startswith("/v1/responses/")
        response_id = self.path.split("/")[-1]
        operations.append(("read", response_id))
        item = jobs[response_id]
        if item["status"] == "queued":
            item["status"] = "in_progress"
        elif item["status"] == "in_progress":
            item.update(reply(), id=response_id)
        self.send_response(200)
        self.send_json(item)

    def translated(self):
        assert "Authorization" not in self.headers
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        connections.append(self.connection_id)
        calls.append(data)
        stream = self.headers["Accept"] == "text/event-stream"
        if self.path == "/v1/messages":
            assert (
                self.headers["x-api-key"] == secret
                and self.headers["anthropic-version"] == "2023-06-01"
            )
            assert data["system"] == "rules" and data["model"] == "test-text"
            assert [t["role"] for t in data["messages"]] == [
                "user",
                "assistant",
                "user",
            ]
            assert data["stream"] == stream and data["max_tokens"] == 80
            usage = dict(input_tokens=8, cache_read_input_tokens=2, output_tokens=3)
            value = dict(
                type="message",
                role="assistant",
                content=[dict(type="text", text="abc")],
                stop_reason="end_turn",
                usage=usage,
            )
            frames = [
                dict(type="message_start", message=dict(usage=usage, role="assistant")),
                dict(
                    type="content_block_start",
                    index=0,
                    content_block=dict(type="text", text=""),
                ),
                *[
                    dict(
                        type="content_block_delta",
                        index=0,
                        delta=dict(type="text_delta", text=t),
                    )
                    for t in ["a", "bc"]
                ],
                dict(type="content_block_stop", index=0),
                dict(
                    type="message_delta",
                    delta=dict(stop_reason="end_turn"),
                    usage=dict(output_tokens=3),
                ),
                dict(type="message_stop"),
            ]
        else:
            assert self.headers["x-goog-api-key"] == secret
            assert self.path == "/v1beta/models/test-text:" + (
                "streamGenerateContent?alt=sse" if stream else "generateContent"
            )
            assert data["systemInstruction"]["parts"] == [dict(text="rules")]
            assert [t["role"] for t in data["contents"]] == ["user", "model", "user"]
            assert data["generationConfig"]["maxOutputTokens"] == 80
            usage = dict(
                promptTokenCount=10, cachedContentTokenCount=2, candidatesTokenCount=3
            )

            def candidate(t):
                return dict(content=dict(role="model", parts=[dict(text=t)]))

            value = dict(
                candidates=[dict(candidate("abc"), finishReason="STOP")],
                usageMetadata=usage,
            )
            frames = [
                dict(candidates=[candidate("a")]),
                dict(
                    candidates=[dict(candidate("bc"), finishReason="STOP")],
                    usageMetadata=usage,
                ),
            ]
        self.send_response(200)
        if not stream:
            return self.send_json(value)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        for frame in frames:
            self.wfile.write(("data: " + json.dumps(frame) + "\n\n").encode())

    def do_POST(self):
        if self.path == "/token":
            return self.token()
        if self.path == "/v1/messages" or self.path.startswith("/v1beta/"):
            return self.translated()

        assert self.headers["Authorization"] == "Bearer " + secret
        assert "X-Tenant" not in self.headers
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path == "/events":
            assert self.headers["Idempotency-Key"] == data["event_id"]
            assert set(data) == {"event_id", "kind", "project_id", "reservation_id"}
            if deliveries:
                assert deliveries[0] == data
            deliveries.append(data)
            self.send_response(503 if len(deliveries) == 1 else 204)
            self.send_header("Connection", "close")
            self.end_headers()
            return
        if self.path.endswith("/cancel"):
            assert not data
            response_id = self.path.split("/")[-2]
            operations.append(("cancel", response_id))
            item = jobs[response_id]
            item.update(status="cancelled", usage=None)
            self.send_response(200)
            self.send_json(item)
            return
        assert data["model"] in ("mock-text", "interrupted", "discount")
        connections.append(self.connection_id)
        calls.append(data)
        if self.path == "/v1/responses":
            assert (
                data["store"]
                == (
                    data["input"] == "stored"
                    or (data.get("tools") or [{}])[0].get("type") == "mcp"
                )
                and 0 < data["max_output_tokens"] <= 200
            )
            if data["input"] == "question" and data.get("stream"):
                time.sleep(0.05)
            if data["input"] == "lost-reply":
                self.close_connection = True
                return
            if data["input"] == "throttled":
                self.send_response(429)
                self.send_header("Retry-After", "2")
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            self.send_response(200)
            value = reply()
            if data["input"] == "missing":
                value["usage"] = None
            elif data["input"] == "bad-cache":
                value["usage"]["input_tokens_details"]["cached_tokens"] = 12
            elif data["input"] == "bad-output":
                value["usage"]["output_tokens_details"]["reasoning_tokens"] = 4
            selected = (data.get("tools") or [{}])[0].get("type")
            if selected in ("web_search", "file_search", "code_interpreter"):
                assert (
                    data["max_tool_calls"] == 1 and data["parallel_tool_calls"] is False
                )
                if data["input"] != "unused":
                    item = dict(
                        type=selected + "_call", status="completed", id="item_test"
                    )
                    if selected == "code_interpreter":
                        item["container_id"] = "cntr_allowed"
                    if selected == "web_search":
                        value["output"][0]["content"][0]["annotations"] = [
                            dict(
                                type="url_citation",
                                url="https://docs.invalid/",
                                title="Test",
                                start_index=0,
                                end_index=4,
                            )
                        ]
                    value["output"].insert(0, item)
            elif selected == "mcp":
                assert data["tools"][0]["require_approval"] == "always"
                assert data["tools"][0]["server_url"] == "https://read.invalid/mcp"
                meta = dict(
                    server_label="github", name="read_pr", arguments='{"number":7}'
                )
                if data.get("previous_response_id"):
                    decision = data["input"][0]
                    if decision["approve"]:
                        value["output"].insert(
                            0,
                            dict(
                                meta,
                                type="mcp_call",
                                id="mcp_1",
                                approval_request_id=decision["approval_request_id"],
                                status="completed",
                                output="ok",
                            ),
                        )
                else:
                    value = reply(
                        [
                            dict(
                                meta,
                                type="mcp_approval_request",
                                id="mcpr_" + os.urandom(12).hex(),
                            )
                        ]
                    )
            elif data.get("tools"):
                inputs = data["input"]
                if isinstance(inputs, list) and any(
                    i.get("type") == "function_call_output" for i in inputs
                ):
                    assert (
                        inputs[-1]["call_id"] == "call_x"
                        and inputs[-1]["output"] == "7"
                    )
                else:
                    value = reply(
                        [
                            dict(
                                id="fc_x",
                                type="function_call",
                                name="lookup",
                                arguments='{"number":7}',
                                call_id="call_x",
                                status="completed",
                            )
                        ]
                    )
            if data.get("reasoning"):
                assert data["include"] == ["reasoning.encrypted_content"]
                value["output"].insert(
                    0,
                    dict(
                        type="reasoning",
                        id="rs_x",
                        summary=[dict(type="summary_text", text="summary")],
                        encrypted_content="opaque",
                    ),
                )
                value["usage"]["output_tokens_details"]["reasoning_tokens"] = 2
            if data["store"]:
                value["id"] = "resp_" + os.urandom(16).hex()
            if data.get("background"):
                value.update(status="queued", output=[], usage=None)
            if data["store"]:
                jobs[value["id"]] = value
            if data.get("stream"):
                self.stream_response(value, data["input"] == "interrupt")
            else:
                self.send_json(value)
            return
        assert self.path == "/v1/chat/completions"
        assert data["max_completion_tokens"] == 200
        if data["messages"][0]["content"] == "reject":
            self.send_response(307)
            self.send_header("Location", "https://localhost/redirect")
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(b"private-error")
            return
        self.send_response(200)
        item = dict(id="chatcmpl_1", model="mock-text", created=1)
        if data.get("stream"):
            assert data["stream_options"]["include_usage"]
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Connection", "close")
            self.end_headers()
            for frame in [
                dict(choices=[{"delta": {"content": "ok"}}]),
                dict(choices=[], usage=usage),
            ]:
                self.wfile.write(
                    (
                        "data: "
                        + json.dumps(
                            dict(item, object="chat.completion.chunk", **frame)
                        )
                        + "\r\n\r\n"
                    ).encode()
                )
            self.wfile.write(b"data: [DONE]\n\n")
        else:
            self.send_json(
                dict(
                    item,
                    object="chat.completion",
                    usage=usage,
                    choices=[{"message": {"role": "assistant", "content": "ok"}}],
                )
            )

    def stream_response(self, value, interrupt=False):
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        initial = dict(value, status="in_progress", output=[], usage=None)
        frames = [
            ("created", dict(response=initial)),
            ("in_progress", dict(response=initial)),
        ]
        for i, item in enumerate(value["output"]):
            index = dict(output_index=i, item_id=item["id"])
            if item["type"] == "reasoning":
                frames.extend(
                    [
                        (
                            "output_item.added",
                            dict(output_index=i, item=dict(item, summary=[])),
                        ),
                        (
                            "reasoning_summary_text.delta",
                            dict(**index, summary_index=0, delta="summary"),
                        ),
                        ("output_item.done", dict(output_index=i, item=item)),
                    ]
                )
                continue
            if item["type"] == "function_call":
                frames.extend(
                    [
                        (
                            "output_item.added",
                            dict(
                                output_index=i,
                                item=dict(item, status="in_progress", arguments=""),
                            ),
                        ),
                        (
                            "function_call_arguments.delta",
                            dict(**index, delta=item["arguments"]),
                        ),
                        (
                            "function_call_arguments.done",
                            dict(
                                **index, arguments=item["arguments"], name=item["name"]
                            ),
                        ),
                        ("output_item.done", dict(output_index=i, item=item)),
                    ]
                )
                continue
            empty = dict(item, status="in_progress", content=[])
            frames.append(("output_item.added", dict(output_index=i, item=empty)))
            part = item["content"][0]
            frames.extend(
                [
                    (
                        "content_part.added",
                        dict(**index, content_index=0, part=dict(part, text="")),
                    ),
                    (
                        "output_text.delta",
                        dict(**index, content_index=0, delta=part["text"], logprobs=[]),
                    ),
                    (
                        "output_text.done",
                        dict(**index, content_index=0, text=part["text"], logprobs=[]),
                    ),
                    ("content_part.done", dict(**index, content_index=0, part=part)),
                    ("output_item.done", dict(output_index=i, item=item)),
                ]
            )
        if not interrupt:
            frames.append(("completed", dict(response=value)))
        for seq, (kind, payload) in enumerate(frames):
            name = "response." + kind
            raw = (
                f"event: {name}\r\ndata: "
                + json.dumps(dict(type=name, sequence_number=seq, **payload))
                + "\r\n\r\n"
            ).encode()
            for chunk in (raw[:19], raw[19:]):
                self.wfile.write(f"{len(chunk):x}\r\n".encode() + chunk + b"\r\n")
        self.wfile.write(b"0\r\n\r\n")

    def send_json(self, value):
        payload = json.dumps(value).encode()
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def request(data, status=200, path="/chat/completions", key=None):
    req = Request(
        base + path,
        json.dumps(data).encode() if data is not None else None,
        headers={
            "Authorization": "Bearer " + (key or client["key"]),
            "Content-Type": "application/json",
            "X-Tenant": "spoofed",
        },
    )
    try:
        response = build_opener(ProxyHandler({})).open(req, timeout=10)
    except HTTPError as exc:
        response = exc
    with response:
        assert response.code == status, (response.code, status)
        text = response.read().decode()
        assert all(
            v not in text for v in (secret, client["key"], "private-error", "mock-text")
        )
        return text


with TemporaryDirectory() as tmp:
    cert, private, key, root = [
        Path(tmp) / n for n in ("tls.pem", "tls.key", "token", "ca.pem")
    ]
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-keyout",
            "ca.key",
            "-out",
            root,
            "-subj",
            "/CN=Local CA",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
        ],
        cwd=tmp,
        stderr=subprocess.DEVNULL,
        check=True,
    )
    subprocess.run(
        [
            "openssl",
            "req",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            private,
            "-out",
            "server.csr",
            "-subj",
            "/CN=localhost",
        ],
        cwd=tmp,
        stderr=subprocess.DEVNULL,
        check=True,
    )
    (Path(tmp) / "ext").write_text(
        "subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\n"
    )
    subprocess.run(
        [
            "openssl",
            "x509",
            "-req",
            "-in",
            "server.csr",
            "-CA",
            root,
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-days",
            "1",
            "-out",
            cert,
            "-extfile",
            "ext",
        ],
        cwd=tmp,
        stderr=subprocess.DEVNULL,
        check=True,
    )
    signers = [Path(tmp) / "idp1", Path(tmp) / "idp2"]
    for path in signers:
        subprocess.run(
            ["openssl", "genrsa", "-out", path, "2048"],
            stderr=subprocess.DEVNULL,
            check=True,
        )
    secret = secrets.token_hex(24)
    key.write_text(secret)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, private)
    with ThreadingHTTPServer(("127.0.0.1", 0), Origin) as server:
        server.socket = context.wrap_socket(server.socket, server_side=True)
        Thread(target=server.serve_forever, daemon=True).start()
        print(
            json.dumps(
                dict(
                    provider="local",
                    model="mock-text",
                    rate_id="text-v2",
                    secret_ref="vault://test/mock",
                    origin=f"https://127.0.0.1:{server.server_port}",
                    key_file=str(key),
                    ca_file=str(root),
                    input_ceiling=2000,
                    output_ceiling=200,
                    timeout_secs=5,
                )
            ),
            flush=True,
        )
        client = json.loads(input())
        base = f"http://127.0.0.1:{client['port']}/v1"
        chat = {"model": "review", "messages": [{"role": "user", "content": "hello"}]}
        request(chat, 401, key="invalid")
        request(dict(chat, model="forbidden"), 403)
        assert len(deliveries) == 2
        marker = "sk-" + "x" * 32
        request(dict(chat, messages=[dict(role="user", content=marker)]), 403)
        request(
            dict(model="review", input="safe", instructions=marker), 403, "/responses"
        )
        assert not calls
        assert json.loads(request(chat))["model"] == "review"
        assert request(dict(chat, stream=True)).endswith("[DONE]\n\n")
        chat["messages"][0]["content"] = "reject"
        request(chat, 502)
        assert len(calls) == 3
        assert connections[0] is connections[1]
        assert connections[1] is not connections[2]  # Server requested close.
        basic = dict(model="review", input="question", max_output_tokens=80)
        request(basic, 401, "/responses", key="unauthorized")
        request(dict(basic, store="true"), 400, "/responses")
        request(dict(basic, max_output_tokens=201), 422, "/responses")
        assert len(calls) == 3
        answered = json.loads(request(basic, 200, "/responses"))
        assert (
            answered["model"] == "review"
            and answered["output"][0]["content"][0]["text"] == "ready"
        )
        assert len(calls) == 4 and calls[-1]["max_output_tokens"] == 80
        streamed = request(dict(basic, stream=True), 200, "/responses")
        assert (
            "event: response.output_text.delta" in streamed
            and "event: response.completed" in streamed
        )
        assert "[DONE]" not in streamed
        broken = request(dict(basic, input="interrupt", stream=True), 200, "/responses")
        assert "event: response.completed" not in broken
        assert len(calls) == 6
        tools = [
            dict(
                type="function",
                name="lookup",
                parameters={
                    "type": "object",
                    "properties": {"number": {"type": "integer"}},
                },
            )
        ]
        function = dict(basic, tools=tools)
        result = json.loads(request(function, 200, "/responses"))["output"][0]
        assert connections[5] is not connections[6]  # Missing SSE terminal.
        assert result["type"] == "function_call" and result["name"] == "lookup"
        assert json.loads(result["arguments"]) == {"number": 7}
        wire = request(dict(function, stream=True), 200, "/responses")
        assert (
            "response.function_call_arguments.delta" in wire
            and "response.completed" in wire
        )
        assert len(calls) == 8
        results = dict(type="function_call_output", call_id="call_x", output="7")
        inputs = [dict(role="user", content="lookup"), result, results]
        request(
            dict(function, input=[result, dict(results, call_id="unknown")]),
            400,
            "/responses",
        )
        request(dict(function, input=inputs + [results]), 400, "/responses")
        answered = json.loads(request(dict(function, input=inputs), 200, "/responses"))
        assert answered["output"][0]["content"][0]["text"] == "ready"
        assert len(calls) == 9 and calls[-1]["input"] == inputs
        thinking = dict(
            basic, reasoning={"effort": "low"}, include=["reasoning.encrypted_content"]
        )
        out = json.loads(request(thinking, 200, "/responses"))["output"]
        assert out[0]["encrypted_content"] == "opaque"
        wire = request(
            dict(
                thinking, stream=True, input=out + [dict(role="user", content="again")]
            ),
            200,
            "/responses",
        )
        assert (
            calls[-1]["input"][0] == out[0]
            and "response.reasoning_summary_text.delta" in wire
        )
        assert "response.completed" in wire and len(calls) == 11
        for invalid in ("missing", "bad-cache", "bad-output"):
            request(dict(basic, input=invalid), 502, "/responses")
        assert len(calls) == 14
        assert (
            len(set(connections[11:14])) == 3
        )  # Invalid receipts retire their connection.
        if os.environ.get("CELESTIA_TEST_SDK", "1") == "1":
            from agent_client import exercise

            asyncio.run(exercise(client["port"], client["key"]))
            assert len(calls) == 18
            assert (
                len(set(connections[14:18])) == 1
            )  # Four SDK turns, one TLS connection.
            for i in (14, 16):
                assert calls[i]["tools"][0]["name"] == "lookup"
                assert calls[i + 1]["input"][-1]["type"] == "function_call_output"
        stored = json.loads(
            request(dict(function, input="stored", store=True), 200, "/responses")
        )
        follow = dict(function, input=[results], previous_response_id=stored["id"])
        before = len(calls)
        request(follow, 404, "/responses", key=client["second"])
        request(dict(follow, previous_response_id="resp_missing"), 404, "/responses")
        request(dict(follow, input="skip"), 400, "/responses")
        request(dict(follow, input=[dict(results, call_id="bad")]), 400, "/responses")
        assert len(calls) == before
        request(follow, 200, "/responses")
        assert calls[-1]["previous_response_id"] == stored["id"]
        wire = request(
            dict(basic, input="stored", store=True, stream=True), 200, "/responses"
        )
        ref = json.loads(
            [s[6:] for s in wire.splitlines() if s.startswith("data: ")][-1]
        )["response"]["id"]
        before = len(calls)
        request(dict(basic, input="throttled"), 429, "/responses")
        request(dict(basic, previous_response_id=ref), 503, "/responses")
        assert len(calls) == before + 1
        request(basic, 200, "/responses")
        request(basic, 200, "/responses", key=client["second"])
        assert [c["model"] for c in calls[before:]] == [
            "mock-text",
            "interrupted",
            "mock-text",
        ]
        time.sleep(2.1)
        request(dict(basic, previous_response_id=ref), 200, "/responses")
        assert calls[-1]["model"] == "mock-text"
        request(dict(basic, background=True), 400, "/responses")
        bg = dict(basic, store=True, input="stored", background=True)
        request(dict(bg, stream=True), 400, "/responses")
        queued = json.loads(request(bg, 200, "/responses"))
        assert queued["status"] == "queued"
        path = "/responses/" + queued["id"]
        request(None, 404, path, client["second"])
        request({}, 404, path + "/cancel", client["second"])
        request(dict(basic, previous_response_id=queued["id"]), 404, "/responses")
        assert not operations
        assert json.loads(request(None, 200, path))["status"] == "in_progress"
        with ThreadPoolExecutor(max_workers=4) as readers:
            replies = list(readers.map(lambda _: request(None, 200, path), range(4)))
        assert all(json.loads(body)["status"] == "completed" for body in replies)
        finished = jobs[queued["id"]]
        # The same terminal status cannot silently replace pending tool IDs.
        jobs[queued["id"]] = dict(
            finished,
            output=[
                dict(
                    type="function_call", name="lookup", arguments="{}", call_id="late"
                )
            ],
        )
        request(None, 502, path)
        jobs[queued["id"]] = dict(
            finished, usage=dict(finished["usage"], output_tokens=4, total_tokens=14)
        )
        request(None, 502, path)
        jobs[queued["id"]] = finished
        assert json.loads(request({}, 200, path + "/cancel"))["status"] == "completed"
        aborted = json.loads(request(bg, 200, "/responses"))
        path = "/responses/" + aborted["id"]
        for _ in range(2):
            assert (
                json.loads(request({}, 200, path + "/cancel"))["status"] == "cancelled"
            )
        assert operations.count(("cancel", aborted["id"])) == 1
        assert ("cancel", queued["id"]) not in operations
        request(dict(basic, previous_response_id=aborted["id"]), 404, "/responses")
        # A late contradictory completion must never turn the cancelled job into a charge.
        jobs[aborted["id"]] = dict(reply(), id=aborted["id"])
        request(None, 502, path)
        request(None, 404, "/responses/resp_unknown")
        remote = dict(
            type="mcp",
            server_label="github",
            server_url="https://read.invalid/mcp",
            allowed_tools=["read_pr"],
            require_approval="always",
        )
        prompt = dict(basic, tools=[remote], store=True, input="stored")
        before = len(calls)
        request(prompt, 403, "/responses", client["second"])
        request(
            dict(prompt, tools=[dict(remote, server_url="https://other.invalid/mcp")]),
            503,
            "/responses",
        )
        request(
            dict(prompt, tools=[dict(remote, allowed_tools=["merge_pr"])]),
            403,
            "/responses",
        )
        for unsafe in [
            dict(require_approval="never"),
            dict(headers={"Authorization": "bad"}),
            dict(allowed_tools=[]),
        ]:
            request(dict(prompt, tools=[dict(remote, **unsafe)]), 400, "/responses")
        assert len(calls) == before
        for approved in (False, True):
            proposal = json.loads(request(prompt, 200, "/responses"))
            assert proposal["output"][0]["type"] == "mcp_approval_request"
            approval = dict(
                type="mcp_approval_response",
                approval_request_id=proposal["output"][0]["id"],
                approve=approved,
            )
            decision = dict(
                prompt, previous_response_id=proposal["id"], input=[approval]
            )
            request(
                dict(decision, input=[dict(approval, approval_request_id="fake")]),
                422,
                "/responses",
            )
            request(dict(basic, previous_response_id=proposal["id"]), 422, "/responses")
            response = json.loads(request(decision, 200, "/responses"))
            assert (response["output"][0]["type"] == "mcp_call") == approved
            request(decision, 409, "/responses")
        assert len(calls) == before + 4
        for alias in ["anthropic", "gemini"]:
            turn = dict(
                basic,
                model=alias,
                instructions="rules",
                input=[
                    dict(role="user", content="q"),
                    dict(role="assistant", content="r"),
                    dict(role="user", content="next"),
                ],
            )
            before = len(calls)
            request(dict(turn, tools=tools), 422, "/responses")
            request(dict(turn, reasoning={"effort": "high"}), 422, "/responses")
            request(
                dict(turn, input=[dict(role="developer", content="test")]),
                422,
                "/responses",
            )
            assert len(calls) == before
            answer = json.loads(request(turn, 200, "/responses"))
            assert (
                answer["model"] == alias
                and answer["output"][0]["content"][0]["text"] == "abc"
            )
            wire = request(dict(turn, stream=True), 200, "/responses")
            frames = [
                json.loads(l[6:]) for l in wire.splitlines() if l.startswith("data: ")
            ]
            assert [e["sequence_number"] for e in frames] == list(range(len(frames)))
            assert [
                e["delta"] for e in frames if e["type"] == "response.output_text.delta"
            ] == ["a", "bc"]
            assert frames[-1]["type"] == "response.completed"
            assert frames[-1]["response"]["usage"] == answer["usage"]
        priced = dict(basic, model="economy")
        request(priced, 200, "/responses")
        assert calls[-1]["model"] == "discount"
        large = dict(priced, max_output_tokens=150)
        request(large, 200, "/responses")
        assert calls[-1]["model"] == "mock-text"
        assert (
            connections[-1] is not connections[-2]
        )  # Same origin, different bindings.
        before = len(calls)
        request(large, 403, "/responses", client["limited"])
        request(dict(priced, tier="premium"), 400, "/responses", client["limited"])
        assert len(calls) == before
        web = dict(type="web_search")
        files = dict(type="file_search", vector_store_ids=["vs_allowed"])
        code = dict(type="code_interpreter", container="cntr_allowed")
        before = len(calls)
        for bad in [
            dict(files, vector_store_ids=["vs_unknown"]),
            dict(code, container="cntr_unknown"),
        ]:
            request(dict(basic, tools=[bad]), 503, "/responses")
        request(dict(basic, tools=[dict(code, container="auto")]), 400, "/responses")
        request(dict(basic, tools=[web], stream=True), 400, "/responses")
        request(dict(basic, tools=[files]), 403, "/responses", client["second"])
        assert len(calls) == before
        for tool in (web, files, code):
            answer = json.loads(request(dict(basic, tools=[tool]), 200, "/responses"))
            assert answer["output"][0]["type"] == tool["type"] + "_call"
            if tool == web:
                assert (
                    answer["output"][1]["content"][0]["annotations"][0]["title"]
                    == "Test"
                )
        request(dict(basic, tools=[web], input="unused"), 200, "/responses")
        before = len(calls)
        request(dict(basic, input="lost-reply"), 502, "/responses")
        assert len(calls) == before + 1 and connections[-1] is connections[-2]
        server.shutdown()
