"""Stand in for Tailscale Serve. Only the fixture supplies the caller identity."""
import contextlib
import http.client
import http.server
import json
import pathlib
import ssl
import subprocess
import sys
import threading
import urllib.parse

root = pathlib.Path(sys.argv[1])
upstream = urllib.parse.urlsplit(sys.argv[2])
grant = json.dumps({"codestrap.me/cap/mallard": [{"caller": "agent-fixture", "scopes": ["query"], "denySchemas": ["private"]}]})
batch = threading.Barrier(4, timeout=10)
lock = threading.Lock()
active = peak = 0

def openssl(*args):
    subprocess.run(["openssl", *args], cwd=root, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, check=True)

(root / "ca.cnf").write_text("[req]\ndistinguished_name=dn\nx509_extensions=ca\n[dn]\n[ca]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\nsubjectKeyIdentifier=hash\n")
(root / "leaf.cnf").write_text("basicConstraints=critical,CA:FALSE\nsubjectAltName=IP:127.0.0.1\nextendedKeyUsage=serverAuth\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n")
key = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes"]
openssl("req", "-x509", *key, "-subj", "/CN=Mallard test CA", "-days", "1", "-config", "ca.cnf", "-keyout", "ca.key", "-out", "ca.pem")
openssl("req", "-new", *key, "-subj", "/CN=localhost", "-keyout", "server.key", "-out", "server.csr")
openssl("x509", "-req", "-in", "server.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-set_serial", "2", "-days", "1", "-extfile", "leaf.cnf", "-out", "server.pem")

class Serve(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True

    def forward(self):
        global active, peak
        if any(k.lower().startswith("tailscale-") or k.lower() == "authorization" for k in self.headers):
            return self.send_error(400, "Only the front door supplies identity")
        data = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        measured = self.path == "/sql" and "/*parallel*/" in json.loads(data)["sql"]
        if measured:
            with lock:
                active += 1
                peak = max(peak, active)
                (root / "peak").write_text(str(peak))
            batch.wait()
        with contextlib.closing(http.client.HTTPConnection(upstream.hostname, upstream.port, timeout=15)) as conn:
            conn.request(self.command, self.path, body=data, headers={
                "Tailscale-App-Capabilities": grant, "Content-Type": "application/json"})
            reply = conn.getresponse()
            body = reply.read()
            if measured:
                with lock:
                    active -= 1
            self.send_response(reply.status)
            for key, value in reply.getheaders():
                if key.lower() == "content-type" or key.lower().startswith("mallard-"):
                    self.send_header(key, value)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    do_GET = do_POST = do_PUT = forward

    def log_message(self, *_args):
        pass

with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Serve) as server:
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(root / "server.pem", root / "server.key")
    server.socket = tls.wrap_socket(server.socket, server_side=True)
    print(f"https://127.0.0.1:{server.server_port}", flush=True)
    server.serve_forever()
