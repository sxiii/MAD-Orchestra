#!/usr/bin/env python3
"""Fake MAD-Engine: an OpenAI-compatible server that returns canned,
role-aware agent results. Lets you exercise the whole orchestrator
(chain order, notes, scores, skip flags, state files) without a GPU.

Usage:
    python3 examples/fake_engine.py            # listens on 127.0.0.1:8099
    mad-orchestra run --project examples/demo/project.toml
"""
import json
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

# Per-role canned AgentResults. The verifyer skips the developer on its
# second appearance so you can watch skip flags take effect.
verifyer_count = 0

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
        content = json.dumps(result_for(role))
        resp = {
            "id": "chatcmpl-fake", "object": "chat.completion", "created": 0,
            "model": body.get("model", "fake"),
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

    def log_message(self, fmt, *args):
        sys.stderr.write("[fake-engine] " + (fmt % args) + "\n")

if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8099
    print(f"fake MAD-Engine listening on 127.0.0.1:{port}", flush=True)
    HTTPServer(("127.0.0.1", port), Handler).serve_forever()