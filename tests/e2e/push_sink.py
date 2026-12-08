"""The push relay's two routes, answering as Apple would accept, and keeping what the Server sent."""
import http.server
import json
import threading


class Sink:
    def __init__(self):
        self.pushes = []
        sink = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers["content-length"])))
                if self.path == "/push-relay/v1/servers":
                    sink.server_id = body["server"]
                    self.reply(201, {"key": f"v1.{body['server']}.signed"})
                elif self.path == "/push-relay/v1/pushes":
                    sink.pushes.append(body)
                    self.reply(200, {"apns_status": 200})
                else:
                    self.reply(404, {"error": "not_found"})

            def reply(self, status, value):
                data = json.dumps(value).encode()
                self.send_response(status)
                self.send_header("content-type", "application/json")
                self.send_header("content-length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def log_message(self, *args):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def to(self, token):
        return [p for p in list(self.pushes) if p["token"] == token]

    def close(self):
        self.server.shutdown()
        self.server.server_close()
