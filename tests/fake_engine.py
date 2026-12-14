#!/usr/bin/env python3
"""Fake MAD-Engine: an OpenAI-compatible server that returns canned,
role-aware agent results. Lets you exercise the whole orchestrator
(chain order, notes, scores, skip flags, state files) without a GPU.

Usage:
    python3 tests/fake_engine.py            # listens on 127.0.0.1:8099
    mad-orchestra run --base-url http://127.0.0.1:8099/v1
"""
import json
import os
import sys
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

# Per-role canned AgentResults. The verifyer skips the developer on its
# second appearance so you can watch skip flags take effect.
verifyer_count = 0

# Optional failure injection (comma-separated role names) for halt-path
# tests: requests whose prompt targets one of these roles get an HTTP 500,
# so the orchestrator records a failed stage instead of a result.
#   FAKE_ENGINE_FAIL_ROLE=developer python3 tests/fake_engine.py
FAIL_ROLES = {r for r in os.environ.get("FAKE_ENGINE_FAIL_ROLE", "").split(",") if r}

# Optional per-request delay in seconds (e.g. 2) so tests can observe
# mid-stage behavior (heartbeat liveness lines) without a real GPU.
DELAY_SECS = float(os.environ.get("FAKE_ENGINE_DELAY", "0") or 0)

def result_for(role: str) -> dict:
    if role == "manager":
        return {
            "summary": "Reviewed state; scoped this iteration to the login module.",
            "next_hint": "developer: keep the diff small",
            "notes": [{"to": "developer", "body": "Focus on src/auth.rs this iteration."}],
        }
    if role == "developer":
        return {
            "summary": "Implemented token refresh; unit tests pass locally.",
            "notes": [{"to": "tester", "body": "Edge case: expired refresh token returns 401."}],
        }
    if role == "tester":
        return {
            "summary": "All 42 tests green; added 3 for the refresh path.",
            "notes": [{"to": "", "body": "Coverage is at 87%."}],
        }
    if role == "deployer":
        return {"summary": "Deployed to staging; smoke checks passed."}
    if role == "verifyer":
        global verifyer_count
        verifyer_count += 1
        out = {"summary": "Verified; no blockers found."}
        if verifyer_count == 1:
            # demo: skip the deployer in the next iteration
            out["skip_next"] = ["deployer"]
        return out
    if role == "scorer":
        return {"summary": "Quality acceptable.", "score": 0.82}
    if role == "critic":
        return {"summary": "No critical issues; token store lacks rotation."}
    return {"summary": f"{role} finished ok"}

class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        sys_text = ""
        for m in body.get("messages", []):
            if m.get("role") == "system":
                c = m.get("content", "")
                if isinstance(c, list):  # content parts: [{"type":"text","text":...}]
                    c = " ".join(p.get("text", "") for p in c if isinstance(p, dict))
                sys_text = c
                break
        role = "agent"
        for r in ("manager", "developer", "tester", "deployer", "verifyer",
                  "scorer", "critic"):
            if f"You are the {r} agent" in sys_text:
                role = r
                break
        if DELAY_SECS > 0:
            time.sleep(DELAY_SECS)
        if role in FAIL_ROLES:
            # Failure injection: a plain 500 makes the engine client fail
            # the stage (recorded as a failed run, error_kind "engine").
            out = json.dumps({"error": f"injected failure for {role}"}).encode()
            self.send_response(500)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(out)))
            self.end_headers()
            self.wfile.write(out)
            return
        content = json.dumps(result_for(role))
        model = body.get("model", "fake")
        if body.get("stream"):
            self.stream_reply(content, model)
            return
        resp = {
            "id": "chatcmpl-fake", "object": "chat.completion", "created": 0,
            "model": model,
            "choices": [{"index": 0,
                         "message": {"role": "assistant", "content": content},
                         "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 320, "completion_tokens": 48,
                      "total_tokens": 368},
        }
        out = json.dumps(resp).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(out)))
        self.end_headers()
        self.wfile.write(out)

    def stream_reply(self, content: str, model: str):
        """OpenAI-style SSE: delta chunks, then a usage chunk, then [DONE]."""
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.end_headers()
        def chunk(delta, finish=None, usage=None):
            return json.dumps({
                "id": "chatcmpl-fake", "object": "chat.completion.chunk",
                "created": 0, "model": model,
                "choices": [{"index": 0, "delta": delta,
                             "finish_reason": finish}],
                **({"usage": usage} if usage else {}),
            })
        # Split the JSON content into a few fragments.
        step = max(1, len(content) // 4)
        for i in range(0, len(content), step):
            data = chunk({"role": "assistant", "content": content[i:i + step]})
            self.wfile.write(f"data: {data}\n\n".encode())
        final = chunk({}, finish="stop",
                      usage={"prompt_tokens": 320, "completion_tokens": 48,
                             "total_tokens": 368})
        self.wfile.write(f"data: {final}\n\n".encode())
        self.wfile.write(b"data: [DONE]\n\n")

    def log_message(self, fmt, *args):
        sys.stderr.write("[fake-engine] " + (fmt % args) + "\n")

if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8099
    print(f"fake MAD-Engine listening on 127.0.0.1:{port}", flush=True)
    HTTPServer(("127.0.0.1", port), Handler).serve_forever()