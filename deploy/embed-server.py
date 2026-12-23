#!/usr/bin/env python3
"""Minimal OpenAI-compatible /v1/embeddings server backed by FastEmbed (ONNX, CPU).

Model: Qwen/Qwen3-Embedding-0.6B-Q (1024-dim, int8, multilingual). Runs on CPU so it
never touches the GPU/`:8082` conversation model. Bound to 0.0.0.0:8792 (tailnet).
"""
import json
import os
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Lock

from fastembed import TextEmbedding

MODEL_NAME = os.environ.get("EMBED_MODEL", "BAAI/bge-m3")
PUBLIC_MODEL = os.environ.get("EMBED_PUBLIC_NAME", "bge-m3")
HOST = os.environ.get("EMBED_HOST", "0.0.0.0")
PORT = int(os.environ.get("EMBED_PORT", "8792"))
TOKEN = os.environ.get("EMBED_AUTH_TOKEN", "")

print(f"loading {MODEL_NAME} ...", flush=True)
_cache = os.environ.get("EMBED_CACHE_DIR") or os.environ.get("HF_HOME") or None
kwargs = {"cache_dir": _cache} if _cache else {}
model = TextEmbedding(model_name=MODEL_NAME, **kwargs)
_lock = Lock()
print("model ready", flush=True)


def embed(texts):
    with _lock:
        return [v.tolist() for v in model.embed(texts)]


class Handler(BaseHTTPRequestHandler):
    server_version = "pans-agent-embed/0.1"

    def _send(self, code, payload):
        body = json.dumps(payload, ensure_ascii=False).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _authorized(self):
        if not TOKEN:
            return True
        return self.headers.get("Authorization") == f"Bearer {TOKEN}"

    def do_GET(self):
        if self.path in ("/health", "/pans/healthz"):
            self._send(200, {"status": "ok", "model": PUBLIC_MODEL, "backend": "fastembed-onnx"})
        else:
            self._send(404, {"error": "not found"})

    def do_POST(self):
        if self.path not in ("/v1/embeddings", "/embeddings"):
            self._send(404, {"error": "not found"})
            return
        if not self._authorized():
            self._send(401, {"error": "unauthorized"})
            return
        try:
            length = int(self.headers.get("Content-Length", "0"))
            req = json.loads(self.rfile.read(length) or b"{}")
            inp = req.get("input", "")
            if isinstance(inp, str):
                texts = [inp]
            elif isinstance(inp, list):
                texts = [str(x) for x in inp]
            else:
                raise ValueError("input must be string or array")
            if not texts:
                raise ValueError("empty input")
            vecs = embed(texts)
        except Exception as exc:
            self._send(400, {"error": str(exc)})
            return
        data = [
            {"object": "embedding", "index": i, "embedding": v} for i, v in enumerate(vecs)
        ]
        self._send(
            200,
            {
                "object": "list",
                "model": req.get("model") or PUBLIC_MODEL,
                "data": data,
                "usage": {"prompt_tokens": 0, "total_tokens": 0},
            },
        )

    def log_message(self, fmt, *args):
        if os.environ.get("EMBED_VERBOSE"):
            sys.stderr.write("%s - %s\n" % (self.address_string(), fmt % args))


if __name__ == "__main__":
    srv = ThreadingHTTPServer((HOST, PORT), Handler)
    print(f"listening on {HOST}:{PORT}", flush=True)
    srv.serve_forever()
