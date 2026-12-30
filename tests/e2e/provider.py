"""A TLS origin plus a black-box API client. Both listeners stay on loopback."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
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


class Origin(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        assert self.headers["Authorization"] == "Bearer " + secret
        assert "X-Tenant" not in self.headers
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert data["model"] in ("mock-text", "interrupted")
        calls.append(data)
        if self.path == "/v1/responses":
            assert data["store"] is False and 0 < data["max_output_tokens"] <= 200
            if data["input"] == "question" and data.get("stream"):
                time.sleep(0.05)
            if data["input"] == "throttled":
                self.send_response(429)
                self.send_header("Retry-After", "2")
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
            if data.get("tools"):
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
            self.end_headers()
            self.wfile.write(b"private-error")
            return
        self.send_response(200)
        item = dict(id="chatcmpl_1", model="mock-text", created=1)
        if data.get("stream"):
            assert data["stream_options"]["include_usage"]
            self.send_header("Content-Type", "text/event-stream")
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
            self.wfile.write(raw[:19])
            self.wfile.write(raw[19:])

    def send_json(self, value):
        payload = json.dumps(value).encode()
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def request(data, status=200, path="/chat/completions", key=None):
    req = Request(
        base + path,
        json.dumps(data).encode(),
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
        assert not calls
        assert json.loads(request(chat))["model"] == "review"
        assert request(dict(chat, stream=True)).endswith("[DONE]\n\n")
        chat["messages"][0]["content"] = "reject"
        request(chat, 502)
        assert len(calls) == 3
        basic = dict(model="review", input="question", max_output_tokens=80)
        request(basic, 401, "/responses", key="unauthorized")
        request(dict(basic, store=True), 400, "/responses")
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
        if os.environ.get("CELESTIA_TEST_SDK", "1") == "1":
            from agent_client import exercise

            asyncio.run(exercise(client["port"], client["key"]))
            assert len(calls) == 18
            for i in (14, 16):
                assert calls[i]["tools"][0]["name"] == "lookup"
                assert calls[i + 1]["input"][-1]["type"] == "function_call_output"
        before = len(calls)
        request(dict(basic, input="throttled"), 429, "/responses")
        assert len(calls) == before + 1
        request(basic, 200, "/responses")
        request(basic, 200, "/responses", key=client["second"])
        assert [c["model"] for c in calls[before:]] == [
            "mock-text",
            "interrupted",
            "mock-text",
        ]
        time.sleep(2.1)
        request(basic, 200, "/responses")
        assert calls[-1]["model"] == "mock-text"
        server.shutdown()
