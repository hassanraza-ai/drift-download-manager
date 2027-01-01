"""Exercise the Linux tray, notifications and activation on a fresh private bus."""

import os
import queue
import subprocess
import sys
import threading
import time
from pathlib import Path

from gi.repository import Gio, GLib

WATCHER = "org.kde.StatusNotifierWatcher"
NOTICES = "org.freedesktop.Notifications"
NOTICE_PATH = "/org/freedesktop/Notifications"
DBUS = "org.freedesktop.DBus"
MENU = "com.canonical.dbusmenu"
SNI = "org.kde.StatusNotifierItem"
XML = f"""<node>
<interface name="{WATCHER}">
  <method name="RegisterStatusNotifierItem"><arg type="s" direction="in"/></method>
  <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
</interface>
<interface name="{NOTICES}">
  <method name="Notify">
    <arg type="s"/><arg type="u"/><arg type="s"/><arg type="s"/><arg type="s"/>
    <arg type="as"/><arg type="a{{sv}}"/><arg type="i"/>
    <arg type="u" direction="out"/>
  </method>
  <signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
</interface>
</node>"""


def call(bus, service, path, interface, method, signature, *args):
    return bus.call_sync(
        service,
        path,
        interface,
        method,
        GLib.Variant(signature, args),
        None,
        Gio.DBusCallFlags.NONE,
        2500,
        None,
    ).unpack()


def verify_menu(bus, service):
    def wait_for_title(title):
        deadline = time.monotonic() + 7
        while time.monotonic() < deadline:
            (value,) = call(
                bus,
                service,
                "/StatusNotifierItem",
                DBUS + ".Properties",
                "Get",
                "(ss)",
                SNI,
                "Title",
            )
            if value == title:
                return
            time.sleep(0.03)
        raise AssertionError((title, value))

    wait_for_title("Drift · 128 KiB/s")
    call(bus, service, "/StatusNotifierItem", SNI, "Activate", "(ii)", 0, 0)
    wait_for_title("Drift · 512 KiB/s")
    _, layout = call(bus, service, "/MenuBar", MENU, "GetLayout", "(iias)", 0, -1, [])
    nodes = layout[2]
    assert [row[1]["label"] for row in nodes] == [
        "Drift · 512 KiB/s",
        "Mostrar",
        "Pausar",
        "Velocidad",
        "Salir",
    ], nodes
    limits = nodes[3][2]
    assert [row[1]["label"] for row in limits] == [
        "Restablecer",
        "256 KiB/s",
        "1 MiB/s",
        "10 MiB/s",
    ], limits
    for row in [nodes[1], nodes[2], *limits[1:], limits[0], nodes[4]]:
        call(
            bus,
            service,
            "/MenuBar",
            MENU,
            "Event",
            "(isvu)",
            row[0],
            "clicked",
            GLib.Variant("i", 0),
            0,
        )


def verify_notifications(bus, messages):
    for index, (expected, sound, action) in enumerate(
        [
            ("Completadas (1)", "complete", "folder"),
            ("Error (1)", "dialog-warning", "show"),
            ("Completadas (2)", None, "default"),
            ("Completadas (3)", None, "folder"),
            ("Error (1)", None, "Carpeta"),
        ],
        1,
    ):
        app, replace, icon, title, body, actions, hints, timeout = messages.get(
            timeout=8
        )
        assert (app, replace, icon, title, body, timeout) == (
            "Drift",
            0,
            "io.github.hassanraza_ai.Drift",
            expected,
            "",
            8000,
        ), (app, replace, icon, title, body, timeout)
        assert actions == ["show", "Mostrar"] + (
            ["folder", "Carpeta"] if index == 1 else []
        ), actions
        assert hints.get("sound-name") == sound and bool(
            hints.get("suppress-sound")
        ) == (sound is None), hints
        # A desktop action follows the Notify reply. Allow the client to
        # subscribe to the corresponding action signal first.
        time.sleep(0.25)
        bus.emit_signal(
            None,
            NOTICE_PATH,
            NOTICES,
            "ActionInvoked",
            GLib.Variant("(us)", (index, action)),
        )


def run():
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    watcher = queue.Queue()
    messages = queue.Queue()
    next_id = 0

    def handle(connection, sender, path, interface, method, params, reply):
        nonlocal next_id
        if method == "RegisterStatusNotifierItem":
            reply.return_value(None)
            watcher.put(params.unpack()[0])
        else:
            next_id += 1
            reply.return_value(GLib.Variant("(u)", (next_id,)))
            messages.put(params.unpack())

    info = Gio.DBusNodeInfo.new_for_xml(XML)
    for path, interface in zip(
        ["/StatusNotifierWatcher", NOTICE_PATH], info.interfaces, strict=True
    ):
        assert call(
            bus,
            DBUS,
            "/org/freedesktop/DBus",
            DBUS,
            "RequestName",
            "(su)",
            interface.name,
            4,
        ) == (1,)
        bus.register_object(
            path, interface, handle, lambda *_: GLib.Variant("b", True), None
        )
    loop = GLib.MainLoop()
    server = threading.Thread(target=loop.run, daemon=True)
    server.start()
    try:
        with subprocess.Popen(
            [
                "cargo",
                "test",
                "--locked",
                "-p",
                "drift-platform",
                "--test",
                "linux_shell",
                "--",
                "--ignored",
                "--nocapture",
            ],
            env=dict(os.environ, DRIFT_SHELL_PROBE="isolated"),
        ) as driver:
            try:
                verify_menu(bus, watcher.get(timeout=12))
                verify_notifications(bus, messages)
                assert driver.wait(timeout=10) == 0
            finally:
                if driver.poll() is None:
                    driver.terminate()
        print(
            "Verified D-Bus tray speed, menu translation, eight actions, five notifications, sound hints and activation"
        )
    finally:
        loop.quit()
        server.join(2)


if __name__ == "__main__":
    if sys.argv[1:] == ["--private-bus"]:
        if not os.environ.get("DBUS_SESSION_BUS_ADDRESS") or (
            os.environ["DBUS_SESSION_BUS_ADDRESS"] == os.environ["DRIFT_PARENT_BUS"]
        ):
            raise SystemExit("This test requires a fresh D-Bus session")
        run()
    else:
        subprocess.run(
            [
                "cargo",
                "test",
                "--locked",
                "-p",
                "drift-platform",
                "--test",
                "linux_shell",
                "--no-run",
            ],
            check=True,
        )
        subprocess.run(
            [
                "dbus-run-session",
                "--",
                sys.executable,
                "-P",
                str(Path(__file__).resolve()),
                "--private-bus",
            ],
            env=dict(
                os.environ,
                DRIFT_PARENT_BUS=os.environ.get("DBUS_SESSION_BUS_ADDRESS", ""),
            ),
            check=True,
        )
