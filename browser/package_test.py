"""Check user installers against disposable profiles and the built binary."""

import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from firefox_runner import registration
from package import HOST, install_user, load_manifests, origins


class Installer(unittest.TestCase):
    def test_firefox_runner_registration_never_replaces_existing_or_changed_entries(
        self,
    ):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            manifest = root / "registrations" / (HOST + ".json")
            host = root / "test host"
            with self.assertRaisesRegex(RuntimeError, "fixture"):
                with registration(manifest, host):
                    entry = json.loads(manifest.read_text())
                    self.assertEqual(entry["path"], str(host))
                    self.assertEqual(
                        entry["allowed_extensions"],
                        origins(load_manifests())[1]["allowed_extensions"],
                    )
                    with self.assertRaises(FileExistsError):
                        with registration(manifest, host):
                            self.fail("overwrote Firefox registration")
                    raise RuntimeError("fixture")
            self.assertFalse(manifest.exists())
            with registration(manifest, host):
                manifest.write_bytes(b"replacement")
            self.assertEqual(manifest.read_bytes(), b"replacement")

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
                sibling = paths[0].with_name("other.json")
                sibling.write_text("other")
                registrations = paths + [launcher]
                before = [path.stat().st_ino for path in registrations]
                with patch.dict(os.environ, XDG_CONFIG_HOME=str(home / "config")):
                    install_user(home, binary, manifests, system)
                    self.assertEqual(
                        before, [path.stat().st_ino for path in registrations]
                    )
                    for _ in range(2):
                        install_user(home, binary, manifests, system, remove=True)
                self.assertFalse(any(path.exists() for path in registrations))
                self.assertEqual(sibling.read_text(), "other")

    def test_conflicts_are_detected_before_changing_any_registration(self):
        manifests = load_manifests()
        with tempfile.TemporaryDirectory() as tmp, patch.dict(
            os.environ, XDG_CONFIG_HOME="relative"
        ):
            home = Path(tmp)
            binary = home / "drift"
            binary.touch(mode=0o700)

            def update(remove=False):
                install_user(home, binary, manifests, "linux", remove=remove)

            update()
            launcher = home / ".config/Drift/native-host"
            manifest = home / f".mozilla/native-messaging-hosts/{HOST}.json"
            for changed in (manifest, launcher):
                original = changed.read_bytes()
                changed.write_bytes(b"x" * len(original))
                for remove in (True, False):
                    with self.assertRaises(ValueError):
                        update(remove)
                    self.assertEqual(changed.read_bytes(), b"x" * len(original))
                    self.assertTrue(launcher.is_file())
                    self.assertEqual(len(list(home.rglob(f"{HOST}.json"))), 6)
                changed.write_bytes(original)
            binary.unlink()
            update(True)
            self.assertFalse(launcher.exists())
            self.assertFalse(manifest.exists())

    def test_linked_profiles_and_files(self):
        with tempfile.TemporaryDirectory() as tmp, patch.dict(
            os.environ, XDG_CONFIG_HOME=""
        ):
            home = Path(tmp)
            binary = home / "drift"
            binary.touch(mode=0o700)
            other = home / "other"
            other.mkdir()
            config = home / ".config"
            config.symlink_to(other, target_is_directory=True)
            manifests = load_manifests()
            for remove in (True, False):
                with self.assertRaises(ValueError):
                    install_user(home, binary, manifests, "linux", remove=remove)
            self.assertEqual(list(other.iterdir()), [])
            config.unlink()
            last = home / f".mozilla/native-messaging-hosts/{HOST}.json"
            last.parent.mkdir(parents=True)
            last.symlink_to(other / "missing")
            with self.assertRaises(ValueError):
                install_user(home, binary, manifests, "linux")
            self.assertFalse(config.exists())
            self.assertTrue(last.is_symlink())


if __name__ == "__main__":
    unittest.main()
