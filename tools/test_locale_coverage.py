"""Exercise the translation guard with isolated copies of catalog data."""

import shutil
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import locale_coverage as audit


class CoverageTests(unittest.TestCase):
    def test_untranslated_control(self):
        with TemporaryDirectory() as tmp, patch.object(audit, "ROOT", Path(tmp)):
            src = audit.ROOT / "src"
            src.mkdir()
            (src / "ui.rs").write_text('ui.button("Translate this button");')
            with self.assertRaisesRegex(SystemExit, "Translate this button"):
                audit.main()

    def test_broken_command(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            core = root / "drift-core/src"
            core.mkdir(parents=True)
            shutil.copy(audit.CATALOGS.parents[1] / "drift-core/src/languages.rs", core)
            root = root / "drift-ui"
            counts = shutil.copytree(audit.CATALOGS.parent / "counts", root / "counts")
            copies = shutil.copytree(audit.CATALOGS, root / "locales")
            with patch.object(audit, "CATALOGS", copies):
                audit.check_catalogs()
                count = counts / "de.ftl"
                original = count.read_text(encoding="utf-8")
                count.write_text(original * 2, encoding="utf-8")
                with self.assertRaisesRegex(SystemExit, "Invalid count catalog"):
                    audit.check_catalogs()
                count.write_text(original, encoding="utf-8")
                path = copies / "de.ftl"
                text = path.read_text(encoding="utf-8")
                path.write_text(
                    text.replace("drift login set", "drift login-set"), encoding="utf-8"
                )
                with self.assertRaisesRegex(SystemExit, "example syntax changed"):
                    audit.check_catalogs()


if __name__ == "__main__":
    unittest.main()
