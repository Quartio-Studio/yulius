"""SPEC-693 spanning fixture: the controlled endpoint behind the bound host api.span.example.
Answers with the authorization the proxy injected; /repo.git/info/refs answers as an empty Git
repository, so git ls-remote ends 0. Usage: python3 -I span-upstream.py <port> <cert> <key>"""
import http.server, ssl, sys

def pkt(s):
    return b"%04x" % (len(s) + 4) + s

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        auth = self.headers.get("Authorization", "-")
        if self.path.startswith("/repo.git/info/refs"):
            body = (pkt(b"# service=git-upload-pack\n") + b"0000"
                    + pkt(b"0" * 40 + b" capabilities^{}\x00agent=span\n") + b"0000")
            kind = "application/x-git-upload-pack-advertisement"
        else:
            body, kind = ("auth=" + auth).encode(), "text/plain"
        self.send_response(200 if auth.startswith("Bearer ") else 401)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass

server = http.server.ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(sys.argv[2], sys.argv[3])
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
