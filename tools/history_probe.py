"""Observe distinct row paints in a disposable, software-rendered X11 desktop."""

import argparse
from contextlib import closing
import json
from math import ceil
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time
from uuid import uuid4
from zlib import crc32

from Xlib import X, XK, display
from Xlib.ext import xtest


def seed(folder, count):
    profile = folder / "Drift"
    profile.mkdir()
    jobs = [
        dict(
            id=uuid4().hex,
            url=f"https://example.invalid/{n}.bin",
            name=f"item-{n:05}.bin",
            folder=str(folder),
            received=0,
            status="Paused",
        )
        for n in range(count)
    ]
    settings = dict(active=1, connections=1, folder=str(folder), watch_clipboard=False)
    (profile / "queue.json").write_text(json.dumps(dict(settings=settings, jobs=jobs)))
    return profile / "drift.db"


def sample(screen, desktop, count, select_all):
    root = screen.screen().root
    until = time.monotonic() + 30
    while True:
        assert (
            desktop.poll() is None and time.monotonic() < until
        ), "Drift failed to map its window"
        windows = [
            w
            for w in root.query_tree().children
            if w.get_attributes().map_state == X.IsViewable
            and w.get_geometry().width >= 1000
        ]
        if len(windows) == 1:
            break
        time.sleep(0.05)
    window = windows[0]
    # The Xvfb display has no window manager. The pointer stays outside the
    # filename column so hover changes cannot count as a new set of rows.
    window.warp_pointer(625, 360)
    screen.sync()
    time.sleep(1.5)

    def rows():
        return crc32(window.get_image(231, 172, 190, 315, X.ZPixmap, 0xFFFFFFFF).data)

    if select_all:
        original = rows()
        window.set_input_focus(X.RevertToParent, X.CurrentTime)
        screen.sync()
        control = screen.keysym_to_keycode(XK.XK_Control_L)
        letter = screen.keysym_to_keycode(XK.XK_a)
        for key in (control, letter):
            xtest.fake_input(screen, X.KeyPress, key)
        screen.sync()
        for key in (letter, control):
            xtest.fake_input(screen, X.KeyRelease, key)
        screen.sync()
        time.sleep(0.5)
        assert rows() != original, "Ctrl+A did not change visible rows"

    before = rows()
    start = time.monotonic()
    next_wheel = start
    times = []
    distinct = set()
    previous = before
    samples = 0
    wheels = 0
    while (now := time.monotonic()) - start < 6:
        if now >= next_wheel:
            xtest.fake_input(screen, X.ButtonPress, 5)
            xtest.fake_input(screen, X.ButtonRelease, 5)
            next_wheel = now + 1 / 120
            wheels += 1
        current = rows()
        observed = time.monotonic()
        if observed - start >= 1:
            samples += 1
            if current != previous:
                times.append(observed)
                distinct.add(current)
        previous = current
        time.sleep(0.001)
    elapsed = time.monotonic() - start - 1
    assert desktop.poll() is None and before != previous
    assert len(distinct) > 50, "insufficient distinct row images"
    intervals = sorted(1000 * (b - a) for a, b in zip(times, times[1:]))
    return dict(
        rows=count,
        select_all=select_all,
        display="Xvfb",
        seconds=round(elapsed, 3),
        wheel_events_including_warmup=wheels,
        samples=samples,
        changes=len(times),
        distinct=len(distinct),
        updates_per_second=round(len(times) / elapsed, 2),
        p50_ms=round(intervals[len(intervals) // 2], 2),
        p95_ms=round(intervals[ceil(len(intervals) * 0.95) - 1], 2),
        worst_ms=round(intervals[-1], 2),
    )


def isolated(binary, count, select_all):
    with tempfile.TemporaryDirectory() as tmp, closing(display.Display()) as screen:
        folder = Path(tmp)
        db = seed(folder, count)
        env = dict(
            os.environ,
            HOME=tmp,
            XDG_DATA_HOME=tmp,
            XDG_CONFIG_HOME=tmp,
            XDG_CACHE_HOME=tmp,
            XDG_RUNTIME_DIR=tmp,
            GSETTINGS_BACKEND="memory",
            LIBGL_ALWAYS_SOFTWARE="1",
            WINIT_UNIX_BACKEND="x11",
        )
        with subprocess.Popen([binary], env=env, stdout=subprocess.DEVNULL) as app:
            try:
                result = sample(screen, app, count, select_all)
                with closing(
                    sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)
                ) as connection:
                    assert connection.execute(
                        "SELECT count(*) FROM jobs"
                    ).fetchone() == (count,)
                print(json.dumps(result))
            finally:
                app.kill()
                app.wait(timeout=5)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/release/drift"))
    parser.add_argument("--rows", type=int, default=10000, choices=[2000, 10000])
    parser.add_argument("--select-all", action="store_true")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    if binary.with_name("drift.portable").exists():
        parser.error("Use a non-portable test binary")
    env = dict(os.environ)
    for key in ("DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS"):
        env.pop(key, None)
    # Always create a fresh X server before generating input or reading pixels.
    subprocess.run(
        [
            "xvfb-run",
            "-a",
            "-s",
            "-screen 0 1152x768x24 -noreset",
            sys.executable,
            "-c",
            "import history_probe, sys; history_probe.isolated(sys.argv[1],int(sys.argv[2]),bool(int(sys.argv[3])))",
            binary,
            str(args.rows),
            str(int(args.select_all)),
        ],
        cwd=Path(__file__).resolve().parent,
        env=env,
        check=True,
    )
