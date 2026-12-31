"""Linux loopback tests with disposable TLS and SSH keys. No system registration."""

import asyncio
import hashlib
import http.server
import json
import logging
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time

import asyncssh
from pyftpdlib.authorizers import DummyAuthorizer
from pyftpdlib.handlers import FTPHandler, TLS_FTPHandler
from pyftpdlib.servers import FTPServer

BINARY = Path("target/debug/drift").resolve()
HOST = "127.0.0.1"
DATA = hashlib.shake_128(b"test fixture").digest(5 * 1024**2 + 11)


def transfer(root, env, scheme, port, offsets, *args):
    folder = root / (scheme + "-active" if "--ftp-active" in args else scheme)
    folder.mkdir()
    address = f"{scheme}://{HOST}:{port}/file.bin"
    check = "sha256:" + hashlib.sha256(DATA).hexdigest()

    def command(*cmd):
        return [BINARY, *cmd]

    job = subprocess.check_output(
        command(
            "add",
            address,
            "--later",
            "--folder",
            folder,
            "--limit-kib",
            "1024",
            "--checksum",
            check,
            *args,
        ),
        text=True,
        env=env,
    ).strip()
    bitmap = folder / f".drift-{job}.partial" / "ranges.bin"
    proc = subprocess.Popen(command("resume", job), env=env)
    try:
        deadline = time.monotonic() + 30
        while not bitmap.exists():
            if proc.poll() is not None or time.monotonic() > deadline:
                subprocess.run(command("show", job), env=env)
                raise RuntimeError(f"No checkpoint for {scheme}")
            time.sleep(0.02)
    finally:
        if proc.poll() is None:
            proc.kill()
        proc.wait()
    assert not (folder / "file.bin").exists()
    expected = sum(byte.bit_count() for byte in bitmap.read_bytes()[:-4]) * 65536
    assert 0 < expected < len(DATA)
    offsets.clear()
    subprocess.run(command("resume", job), env=env, timeout=40, check=True)
    assert (folder / "file.bin").read_bytes() == DATA
    # Curl checks FTP REST support at offset zero while probing metadata.
    if scheme != "sftp":
        offsets = [offset for offset in offsets if offset]
    assert offsets and offsets[0] == expected, (scheme, expected, offsets[:2])
    print(scheme, "resumed at", offsets[0], "and matched", check, flush=True)


def webdav(root, env):
    offsets = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_PROPFIND(self):
            assert self.headers["Depth"] == "1"
            assert b"getetag" in self.rfile.read(int(self.headers["Content-Length"]))
            body = b"""<D:multistatus xmlns:D="DAV:">
                <D:response><D:href>/file.bin</D:href><D:propstat>
                <D:prop><D:getetag>"dav-1"</D:getetag></D:prop>
                <D:status>HTTP/1.1 200 OK</D:status>
                </D:propstat></D:response></D:multistatus>"""
            self.send_response(207)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            start, end = map(
                int, self.headers["Range"].removeprefix("bytes=").split("-")
            )
            if end:
                offsets.append(start)
            self.send_response(206)
            self.send_header("ETag", '"dav-1"')
            self.send_header("Content-Length", str(end + 1 - start))
            self.send_header("Content-Range", f"bytes {start}-{end}/{len(DATA)}")
            self.end_headers()
            try:
                self.wfile.write(DATA[start : end + 1])
            except (ConnectionResetError, BrokenPipeError):
                pass

    with http.server.ThreadingHTTPServer((HOST, 0), Handler) as server:
        port = server.server_port
        threading.Thread(target=server.serve_forever, daemon=True).start()
        address = f"http://{HOST}:{port}/"
        try:
            listing = json.loads(
                subprocess.check_output([BINARY, "dav", address, "--json"], env=env)
            )
            assert (
                len(listing) == 1
                and listing[0]["url"] == address + "file.bin"
                and listing[0]["etag"] == '"dav-1"'
            )
            transfer(root, env, "http", port, offsets, "--connections", "1")
        finally:
            server.shutdown()


def ftp(root, env, scheme):
    offsets = []

    active_commands = []
    transfer_types = []

    class Handler(FTPHandler if scheme == "ftp" else TLS_FTPHandler):
        def ftp_TYPE(self, line):
            transfer_types.append(line)
            return super().ftp_TYPE(line)

        def ftp_PORT(self, line):
            active_commands.append("PORT")
            return super().ftp_PORT(line)

        def ftp_EPRT(self, line):
            active_commands.append("EPRT")
            return super().ftp_EPRT(line)

        if scheme == "ftps":

            def handle(self):
                self.secure_connection(self.ssl_context)

            def handle_ssl_established(self):
                super().handle()

        def ftp_REST(self, line):
            offsets.append(int(line))
            return super().ftp_REST(line)

    auth = DummyAuthorizer()
    auth.add_anonymous(str(root / "public"), perm="elr")
    Handler.authorizer = auth
    if scheme != "ftp":
        Handler.certfile = str(root / "cert.pem")
        Handler.keyfile = str(root / "key.pem")
        Handler.tls_control_required = True
        Handler.tls_data_required = True
    server = FTPServer((HOST, 0), Handler)
    port = server.socket.getsockname()[1]
    thread = threading.Thread(
        target=server.serve_forever, kwargs={"timeout": 0.1}, daemon=True
    )
    thread.start()
    try:
        address = f"{scheme}://{HOST}:{port}/"

        def listing(base):
            return json.loads(
                subprocess.check_output(
                    [BINARY, "ftp-list", base, "--json"], env=env, timeout=15
                )
            )

        rows = {r["url"]: r for r in listing(address)}
        assert rows[address + "file.bin"]["size"] == len(DATA)
        assert rows[address + "nested/"]["collection"]
        assert (
            listing(address + "nested/")[0]["url"]
            == address + "nested/report%20%231.txt"
        )
        print(scheme, "MLSD sizes and escaped nested file verified", flush=True)
        transfer(root, env, scheme, port, offsets)
        assert not active_commands
        entries = json.loads(
            subprocess.check_output(
                [BINARY, "ftp-list", address, "--ftp-active", "--json"],
                env=env,
                timeout=20,
            )
        )
        assert active_commands and {e["url"] for e in entries} == set(rows)
        active_commands.clear()
        transfer(root, env, scheme, port, offsets, "--ftp-active")
        assert len(active_commands) >= 2
        print(scheme, "active FTP listing and resume verified", flush=True)
        text_folder = root / (scheme + "-text")
        text_folder.mkdir()
        transfer_types.clear()
        subprocess.run(
            [
                BINARY,
                "add",
                address + "data.csv",
                "--folder",
                text_folder,
                "--ftp-ascii",
            ],
            env=env,
            check=True,
            timeout=30,
        )
        assert "A" in transfer_types, transfer_types
        assert (text_folder / "data.csv").read_bytes().splitlines() == [
            b"row,value",
            b"1,first",
        ]
        print(scheme, "ASCII transfer verified", flush=True)
    finally:
        server.close_all()
        thread.join(2)


async def sftp(root, env):
    host = asyncssh.generate_private_key("ssh-ed25519")
    user = asyncssh.generate_private_key("ssh-ed25519")
    user.write_private_key(root / "identity")
    (root / "identity").chmod(0o600)
    sock = str(root / "agent")
    env = dict(env, SSH_AUTH_SOCK=sock)
    agent = subprocess.Popen(["ssh-agent", "-D", "-a", sock], stdout=subprocess.DEVNULL)
    offsets = []

    class Server(asyncssh.SSHServer):
        def public_key_auth_supported(self):
            return True

        def validate_public_key(self, username, key):
            return username == "tester" and user.convert_to_public() == key

    class Files(asyncssh.SFTPServer):
        def read(self, file_obj, offset, size):
            offsets.append(offset)
            return super().read(file_obj, offset, size)

    try:
        for _ in range(100):
            if Path(sock).exists():
                break
            await asyncio.sleep(0.02)
        subprocess.run(["ssh-add", root / "identity"], env=env, check=True)
        async with asyncssh.listen(
            HOST,
            0,
            server_factory=Server,
            server_host_keys=[host],
            sftp_factory=lambda chan: Files(chan, chroot=os.fsencode(root / "public")),
        ) as server:
            port = server.get_port()
            args = ["--ssh-user", "tester", "--ssh-host-key"]
            bad = await asyncio.to_thread(
                subprocess.run,
                [
                    BINARY,
                    "add",
                    f"sftp://{HOST}:{port}/file.bin",
                    "--folder",
                    root,
                    *args,
                    "A" * 43,
                ],
                env=env,
                timeout=20,
            )
            assert bad.returncode and not (root / "file.bin").exists() and not offsets
            await asyncio.to_thread(
                transfer,
                root,
                env,
                "sftp",
                port,
                offsets,
                *args,
                host.get_fingerprint("sha256"),
            )
    finally:
        agent.terminate()
        agent.wait(timeout=10)


if __name__ == "__main__":
    if BINARY.with_name("drift.portable").exists():
        raise SystemExit("Use an isolated non-portable test binary")
    logging.basicConfig(level=logging.ERROR)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / "public").mkdir()
        (root / "public/file.bin").write_bytes(DATA)
        (root / "public/nested").mkdir()
        (root / "public/nested/report #1.txt").write_bytes(b"example")
        (root / "public/data.csv").write_bytes(b"row,value\n1,first\n")
        subprocess.run(
            [
                "openssl",
                "req",
                "-new",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-days",
                "1",
                "-subj",
                "/CN=localhost",
                "-addext",
                "subjectAltName=IP:127.0.0.1",
                "-keyout",
                root / "key.pem",
                "-out",
                root / "cert.pem",
            ],
            stderr=subprocess.DEVNULL,
            check=True,
        )
        env = dict(
            os.environ,
            HOME=tmp,
            USERPROFILE=tmp,
            XDG_DATA_HOME=tmp,
            LOCALAPPDATA=tmp,
            CURL_CA_BUNDLE=str(root / "cert.pem"),
        )
        webdav(root, env)
        for protocol in ["ftp", "ftpes", "ftps"]:
            ftp(root, env, protocol)
        asyncio.run(sftp(root, env))
