"""Assemble and exercise a self-contained portable profile layout for the build host."""

import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from zipfile import ZIP_DEFLATED, ZipFile

ROOT = Path(__file__).resolve().parents[1]


def build(directory, out):
    suffix = ".exe" if os.name == "nt" else ""
    app = directory / ("drift" + suffix)
    host = directory / ("drift-browser-host" + suffix)
    if (directory / "drift.portable").exists():
        raise SystemExit("Use a clean build directory")
    version = subprocess.check_output([app, "--version"], text=True).split()[1]
    triple = next(
        line.split()[1]
        for line in subprocess.check_output(["rustc", "-vV"], text=True).splitlines()
        if line.startswith("host:")
    )
    metadata = subprocess.check_output(
        [
            "cargo",
            "metadata",
            "--format-version",
            "1",
            "--filter-platform",
            triple,
            "--locked",
        ],
        cwd=ROOT,
    )
    notices = subprocess.check_output(
        [sys.executable, "-X", "utf8", ROOT / "packaging/licenses.py"], input=metadata
    )
    out.mkdir(parents=True, exist_ok=True)
    name = f"Drift-{version}-{triple}-portable.zip"
    with tempfile.TemporaryDirectory(dir=out) as tmp:
        stage = Path(tmp).absolute()
        archive = stage / name
        with ZipFile(archive, "w", compression=ZIP_DEFLATED, compresslevel=5) as bundle:
            for file in [app, host, ROOT / "LICENSE"]:
                bundle.write(file, "Drift/" + file.name)
            bundle.writestr("Drift/third-party-licenses.txt", notices)
            bundle.writestr("Drift/drift.portable", b"")
            bundle.writestr(
                "Drift/README.txt",
                "Extract the entire folder before running Drift. Keep drift.portable beside the executable.\n"
                "Jobs, settings and downloads live under data. Close Drift before moving the entire folder.\n"
                "Do not share your data directory. It can contain private URLs.\n",
            )
        with ZipFile(archive) as bundle:
            if bundle.testzip() is not None:
                raise RuntimeError("Archive CRC mismatch")
            bundle.extractall(stage)
        install = stage / "Drift"
        for file in [app, host]:
            (install / file.name).chmod(0o755)
        env = dict(
            os.environ,
            HOME=str(stage),
            XDG_DATA_HOME=str(stage),
            LOCALAPPDATA=str(stage),
            USERPROFILE=str(stage),
        )
        job = subprocess.check_output(
            [install / app.name, "add", "https://example.org/test", "--later"],
            env=env,
            cwd=stage,
            text=True,
        ).strip()
        if not job or not (install / "data/drift.db").is_file():
            raise RuntimeError("Expected a local portable profile")
        moved = stage / "Moved copy"
        install.rename(moved)
        listing = subprocess.check_output(
            [moved / app.name, "list"], env=env, cwd=stage, text=True
        )
        if job not in listing or install.exists():
            raise RuntimeError("Queue did not survive relocation")
        archive.replace(out / name)
    print(out / name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--debug", action="store_true")
    parser.add_argument("--out", type=Path, default=ROOT / "dist")
    args = parser.parse_args()
    build(ROOT / "target" / ("debug" if args.debug else "release"), args.out)
