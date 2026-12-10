"""A small TCP proxy between the Agent and the Server that can break a connection.

It never reads or changes what is sent (the connection is encrypted end to end).
It can only forward, hold back or close.
"""
import select
import socket
import threading

PASS = "pass"
HOLD_RESPONSES = "hold-responses"  # requests reach the Server; its answers are held back
DROP_REQUESTS = "drop-requests"    # the connection closes before a request reaches the Server
DOWN = "down"                      # nothing connects
CUT_LARGE = "cut-large"            # a connection closes once the client has sent more than `limit` bytes


class Proxy:
    def __init__(self, host, port):
        self.target = (host, port)
        self.mode = PASS
        self.limit = 128 * 1024
        self.held = 0          # response bytes held back since the mode was set
        self.connections = 0   # connections accepted since the proxy started
        self._open = set()
        self._lock = threading.Lock()
        self._listener = socket.create_server((host, 0))
        self.port = self._listener.getsockname()[1]
        self._closed = False
        threading.Thread(target=self._accept, daemon=True).start()

    def set(self, mode):
        with self._lock:
            self.mode, self.held = mode, 0
        if mode == DOWN:
            self.cut()

    def cut(self):
        """Close every open connection."""
        with self._lock:
            sockets, self._open = list(self._open), set()
        for each in sockets:
            try:
                each.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

    def close(self):
        self._closed = True
        self._listener.close()
        self.cut()

    def _accept(self):
        while not self._closed:
            try:
                client, _ = self._listener.accept()
            except OSError:
                return
            if self.mode == DOWN:
                client.close()
                continue
            try:
                server = socket.create_connection(self.target, timeout=10)
                server.settimeout(None)
            except OSError:
                client.close()
                continue
            with self._lock:
                self.connections += 1
                self._open |= {client, server}
            threading.Thread(target=self._forward, args=(client, server), daemon=True).start()

    def _forward(self, client, server):
        # The TLS handshake is the client speaking, then the Server. What the client
        # sends after the Server's first answer carries its first request.
        server_spoke = request_sent = False
        sent = 0
        try:
            while True:
                ready, _, _ = select.select([client, server], [], [])
                for source in ready:
                    data = source.recv(65536)
                    if not data:
                        return
                    if source is client:
                        sent += len(data)
                        if self.mode == CUT_LARGE and sent > self.limit:
                            return
                        if server_spoke:
                            if self.mode == DROP_REQUESTS:
                                return
                            request_sent = True
                        server.sendall(data)
                    else:
                        if request_sent and self.mode == HOLD_RESPONSES:
                            with self._lock:
                                self.held += len(data)
                            continue
                        server_spoke = True
                        client.sendall(data)
        except OSError:
            return
        finally:
            for each in (client, server):
                each.close()
            with self._lock:
                self._open -= {client, server}
