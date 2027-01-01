"""Synthetic tunnel trials for login_probe. Never contact a client-selected host."""

import hashlib
import http.server
import select
import socket
import socketserver
import struct
import subprocess
import threading


def verify_tunnels(binary, root, tls, env):
    payload = bytes(range(251)) * 8192
    digest = "sha256:" + hashlib.sha256(payload).hexdigest()
    visits = []
    tunnels = []

    class Origin(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            mode = self.path[1:]
            requested = self.headers.get("Range")
            first = not visits
            visits.append(requested)
            if first and mode in ("busy", "limit"):
                self.send_response(503 if mode == "busy" else 429)
                self.send_header("Retry-After", "0")
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            etag = '"changed"' if mode == "change" and not first else '"file"'
            body = payload
            if requested and mode != "ignore" and not (mode == "late" and not first):
                start, end = requested.removeprefix("bytes=").split("-")
                start = int(start)
                end = min(int(end) if end else len(payload) - 1, len(payload) - 1)
                body = payload[start : end + 1]
                self.send_response(206)
                if mode == "bounds":
                    start += 1
                if mode == "gzip":
                    self.send_header("Content-Encoding", "gzip")
                if mode == "short" and not first:
                    body = body[:-1]
                self.send_header("Content-Range", f"bytes {start}-{end}/{len(payload)}")
            else:
                self.send_response(200)
            self.send_header("ETag", etag)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            if mode == "reset" and len(visits) == 2:
                body = body[:131072]
            try:
                self.wfile.write(body)
            except OSError:
                pass

    def relay(client, kind):
        tunnels.append(kind)
        with socket.create_connection(origin.server_address, timeout=5) as local:
            pair = [client, local]
            try:
                while True:
                    ready, _, _ = select.select(pair, [], [], 5)
                    if not ready:
                        return
                    for source in ready:
                        data = source.recv(16384)
                        if not data:
                            return
                        (client if source is local else local).sendall(data)
            except OSError:
                return

    class Https(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_CONNECT(self):
            if self.path != f"127.0.0.1:{origin.server_port}":
                return self.send_error(404)
            self.send_response_only(200, "Connection established")
            self.end_headers()
            relay(self.connection, "HTTPS")

    class Socks(socketserver.StreamRequestHandler):
        def handle(self):
            self.connection.settimeout(5)
            version = self.rfile.read(1)
            if version == b"\x04":
                expected = struct.pack("!BH", 1, origin.server_port)
                if self.rfile.read(3) != expected:
                    return
                address = self.rfile.read(4)
                if self.rfile.read(1) != b"\x00":
                    return
                if address == socket.inet_aton("127.0.0.1"):
                    kind = "SOCKS4"
                elif address[:3] == bytes(3) and address[3:] not in (b"", b"\x00"):
                    domain = b"files.invalid\0"
                    if self.rfile.read(len(domain)) != domain:
                        return
                    kind = "SOCKS4A"
                else:
                    return
                self.wfile.write(b"\0\x5a" + expected[1:] + address)
            elif version == b"\x05":
                if self.rfile.read(2) != b"\x01\x00":
                    return
                self.wfile.write(b"\x05\x00")
                header = self.rfile.read(4)
                if len(header) != 4 or header[:3] != b"\x05\x01\x00":
                    return
                address = {
                    1: socket.inet_aton("127.0.0.1"),
                    4: socket.inet_pton(socket.AF_INET6, "::1"),
                }.get(header[3])
                if address is None:
                    return
                expected = address + struct.pack("!H", origin.server_port)
                if self.rfile.read(len(expected)) != expected:
                    return
                kind = "SOCKS5"
                self.wfile.write(b"\x05\x00\x00" + header[3:] + expected)
            else:
                return
            relay(self.connection, kind)

    modes = [
        "ok",
        "ignore",
        "bounds",
        "reset",
        "limit",
        "busy",
        "gzip",
        "short",
        "late",
        "change",
    ]
    with http.server.ThreadingHTTPServer(
        ("127.0.0.1", 0), Origin
    ) as origin, http.server.ThreadingHTTPServer(
        ("127.0.0.1", 0), Https
    ) as proxy, socketserver.ThreadingTCPServer(
        ("127.0.0.1", 0), Socks
    ) as socks:
        for server in (origin, proxy, socks):
            if server is not socks:
                server.socket = tls.wrap_socket(server.socket, server_side=True)
            threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for kind, server in [
                ("HTTPS", proxy),
                ("SOCKS4", socks),
                ("SOCKS4A", socks),
                ("SOCKS5", socks),
            ]:
                addr = f"127.0.0.1:{server.server_address[1]}"
                pac = root / "fixture.pac"
                pac.write_text(
                    'function FindProxyForURL(url,host){ return "'
                    + kind
                    + " "
                    + addr
                    + '"; }'
                )
                for flag, value in [
                    ("--proxy", kind.lower() + "://" + addr),
                    ("--pac", str(pac)),
                ]:
                    if kind == "SOCKS5" and flag == "--pac":
                        # PAC SOCKS5 uses remote resolution, tested by drift-testkit.
                        continue
                    for mode in modes:
                        visits.clear()
                        tunnels.clear()
                        name = f"{kind}-{flag[2:]}-{mode}.bin"
                        host = {"SOCKS4A": "files.invalid", "SOCKS5": "localhost"}.get(
                            kind, "127.0.0.1"
                        )
                        url = f"https://{host}:{origin.server_port}/{mode}"
                        result = subprocess.run(
                            [
                                binary,
                                "add",
                                url,
                                flag,
                                value,
                                "--checksum",
                                digest,
                                "--connections",
                                "1",
                                "--folder",
                                root,
                                "--name",
                                name,
                            ],
                            env=env,
                            cwd=root,
                            capture_output=True,
                            timeout=25,
                        )
                        assert result.returncode == 0, (name, result.stderr[-180:])
                        assert (root / name).read_bytes() == payload
                        assert (
                            visits
                            and len(tunnels) >= len(visits)
                            and set(tunnels) == {kind}
                        ), (name, tunnels, visits)
                        if mode in [
                            "bounds",
                            "gzip",
                            "short",
                            "late",
                            "change",
                        ]:
                            assert visits[0] and visits[-1] is None, (name, visits)
                        elif mode == "ignore":
                            assert visits == ["bytes=0-0"], (name, visits)
                        elif mode == "reset":
                            assert any(
                                s and s.startswith("bytes=131072-") for s in visits
                            ), (name, visits)
                    print(
                        f"Verified {len(modes)} {kind} tunnel transfers with {flag}",
                        flush=True,
                    )
        finally:
            for server in (socks, proxy, origin):
                server.shutdown()
