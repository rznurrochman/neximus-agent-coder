# A mock of Nginx Proxy Manager's API on 127.0.0.1:81 (canned answers; changes kept in memory).
import json
from http.server import BaseHTTPRequestHandler, HTTPServer

EMAIL, PASSWORD, TOKEN = "admin@test.invalid", "secret-pass-1", "tok-123"
DATA = {
    "proxy-hosts": [{"id": 7, "domain_names": ["app.example.test"], "forward_scheme": "http", "forward_host": "10.0.0.5", "forward_port": 3000,
                     "certificate_id": 0, "ssl_forced": 0, "http2_support": 0, "hsts_enabled": 0, "hsts_subdomains": 0, "block_exploits": 1,
                     "allow_websocket_upgrade": 1, "access_list_id": 0, "advanced_config": "", "locations": [], "enabled": 1}],
    "redirection-hosts": [], "dead-hosts": [], "streams": [], "access-lists": [],
    "certificates": [{"id": 3, "provider": "letsencrypt", "nice_name": "app.example.test", "domain_names": ["app.example.test"], "expires_on": "2030-01-01 00:00:00", "meta": {}}],
}

class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def send(self, code, obj):
        body = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)
        self.close_connection = True

    def body(self):
        n = int(self.headers.get("Content-Length") or 0)
        return json.loads(self.rfile.read(n) or b"{}") if n else {}

    def authed(self):
        return self.headers.get("Authorization") == "Bearer " + TOKEN

    def route(self):
        p = self.path.split("?")[0].rstrip("/")
        parts = p.split("/")
        return p, parts

    def do_GET(self):
        p, parts = self.route()
        if p == "/api":
            return self.send(200, {"status": "OK", "setup": True, "version": {"major": 2, "minor": 12, "revision": 1}})
        if not self.authed():
            return self.send(401, {"error": {"message": "Unauthorized"}})
        if len(parts) == 4 and parts[2] == "nginx" and parts[3] in DATA:
            return self.send(200, DATA[parts[3]])
        return self.send(404, {"error": {"message": "Not found"}})

    def do_POST(self):
        p, parts = self.route()
        b = self.body()
        if p == "/api/tokens":
            if b.get("identity") == EMAIL and b.get("secret") == PASSWORD:
                return self.send(200, {"token": TOKEN, "expires": "2030-01-01T00:00:00.000Z"})
            return self.send(401, {"error": {"message": "Invalid email or password"}})
        if not self.authed():
            return self.send(401, {"error": {"message": "Unauthorized"}})
        if len(parts) == 4 and parts[3] in DATA:
            b["id"] = 100 + len(DATA[parts[3]])
            DATA[parts[3]].append(b)
            return self.send(201, b)
        if len(parts) == 6 and parts[5] in ("enable", "disable"):
            for o in DATA.get(parts[3], []):
                if str(o["id"]) == parts[4]:
                    o["enabled"] = 1 if parts[5] == "enable" else 0
            return self.send(200, True)
        return self.send(404, {"error": {"message": "Not found"}})

    def do_PUT(self):
        p, parts = self.route()
        b = self.body()
        if not self.authed():
            return self.send(401, {"error": {"message": "Unauthorized"}})
        for o in DATA.get(parts[3], []):
            if len(parts) == 5 and str(o["id"]) == parts[4]:
                o.update(b)
                return self.send(200, o)
        return self.send(404, {"error": {"message": "Not found"}})

    def do_DELETE(self):
        p, parts = self.route()
        if not self.authed():
            return self.send(401, {"error": {"message": "Unauthorized"}})
        DATA[parts[3]] = [o for o in DATA.get(parts[3], []) if str(o["id"]) != parts[4]]
        return self.send(200, True)

    def log_message(self, *a):
        pass

HTTPServer(("127.0.0.1", 81), H).serve_forever()
