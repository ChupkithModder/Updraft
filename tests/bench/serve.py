"""Serves page.html on localhost and keeps the last state it reports in state.json."""
import http.server, os, sys
root = os.path.dirname(os.path.abspath(__file__)); out = sys.argv[1]
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.send_header("content-type", "text/html"); self.end_headers()
        name = "games" if self.path.startswith("/game-") else {"/": "page", "/waits": "waits", "/long": "long", "/tester": "tester", "/feed": "feed", "/traffic": "traffic"}.get(self.path.split("?")[0], "hard")
        if "favicon" not in self.path: self.wfile.write(open(root + "/" + name + ".html", "rb").read())
    def do_POST(self):
        b = self.rfile.read(int(self.headers["content-length"])); open(out, "wb").write(b)
        self.send_response(204); self.end_headers()
    def log_message(self, *a): pass
http.server.HTTPServer(("127.0.0.1", 8791), H).serve_forever()
