"""Check user installers against disposable profiles and the built binary."""

import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from package import HOST, install_user, load_manifests, origins


class Installer(unittest.TestCase):
    def test_unix_profiles(self):
        binary = Path(__file__).resolve().parents[1] / "target/debug/drift"
        manifests = load_manifests()
        for system in ("linux", "darwin"):
            with self.subTest(platform=system), tempfile.TemporaryDirectory() as tmp:
                home = Path(tmp) / "Drift's profile"
                with patch.dict(os.environ, XDG_CONFIG_HOME=str(home / "config")):
                    install_user(home, binary, manifests, system)
                paths = list(home.rglob(f"{HOST}.json"))
                self.assertEqual(len(paths), 6)
                for path in paths:
                    host = json.loads(path.read_text())
                    self.assertEqual(path.stat().st_mode & 0o777, 0o600)
                    self.assertEqual(host["name"], HOST)
                    allowed = origins(manifests)[int("mozilla" in str(path).lower())]
                    self.assertEqual(
                        host.keys() & {"allowed_origins", "allowed_extensions"},
                        allowed.keys(),
                    )
                    self.assertEqual(host | allowed, host)
                launcher = Path(host["path"])
                self.assertEqual(launcher.stat().st_mode & 0o777, 0o700)
                request = b'{"action":"hello"}'
                reply = subprocess.check_output(
                    [launcher],
                    input=struct.pack("=I", len(request)) + request,
                    timeout=10,
                )
                self.assertEqual(struct.unpack("=I", reply[:4])[0], len(reply) - 4)
                self.assertEqual(json.loads(reply[4:])["proto"], 2)


if __name__ == "__main__":
    unittest.main()
