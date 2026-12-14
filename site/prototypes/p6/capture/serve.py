#!/usr/bin/env python3
"""Serves quarry.html (nimbus.html when the Host is nimbus.cloud) at any path; GET /__state returns the current state, GET /__set/<state> changes it.
Run: python3 serve.py 8787   then open http://localhost:8787/login/oauth/authorize?client=claude-code"""
import http.server, os, ssl, sys
STATE = {"s": "empty"}
HERE = os.path.dirname(os.path.abspath(__file__))
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        p = self.path
        if p.startswith("/__state"):
            body = STATE["s"].encode()
            self.send_response(200); self.send_header("Content-Type", "text/plain"); self.send_header("Cache-Control", "no-store")
        elif p.startswith("/__set/"):
            STATE["s"] = p.split("/__set/", 1)[1].split("?")[0]; body = STATE["s"].encode()
            self.send_response(200); self.send_header("Content-Type", "text/plain")
        elif p.startswith("/favicon"):
            self.send_response(404); self.end_headers(); return
        else:
            page = "nimbus.html" if self.headers.get("Host", "").startswith("nimbus.") else "quarry.html"
            with open(os.path.join(HERE, page), "rb") as f: body = f.read()
            self.send_response(200); self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)
srv = http.server.ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1]) if len(sys.argv) > 1 else 8787), H)
if len(sys.argv) > 2:  # serve.py PORT CERT.pem KEY.pem  -> https
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); ctx.load_cert_chain(sys.argv[2], sys.argv[3])
    srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
srv.serve_forever()
