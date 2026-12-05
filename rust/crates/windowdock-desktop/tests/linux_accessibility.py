#!/usr/bin/env python3
"""Verify the compact Linux UI through a private X server and the real AT-SPI bus."""

import contextlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib


WIDTH, HEIGHT = 480, 300
FIXTURE_WINDOWS = 12
TWIN_TITLE = "Fixture terminal twin"
LOCALES = {
    "en": "en_US", "de": "de_DE", "es": "es_MX", "ja": "ja_JP",
    "ko": "ko_KR", "ru": "ru_RU", "th": "th_TH", "tr": "tr_TR",
    "vi": "vi_VN", "zh-Hans": "zh_CN", "zh-Hant": "zh_TW",
}
CATALOGS = Path(__file__).resolve().parents[2] / "windowdock-l10n" / "locales"


def command(*args):
    return subprocess.check_output(args, text=True, timeout=5).strip()


def wait_for(check, reason, timeout=8):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            if result := check():
                return result
        except (GLib.Error, subprocess.CalledProcessError):
            pass
        time.sleep(0.06)
    raise AssertionError(reason)


@contextlib.contextmanager
def process(args, log, **kwargs):
    with log.open("w") as stream:
        child = subprocess.Popen(args, stdout=stream, stderr=stream, **kwargs)
        try:
            yield child
        except Exception:
            print(log.read_text(), file=sys.stderr)
            raise
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait(timeout=3)


def children(node):
    for index in range(node.get_child_count()):
        if child := node.get_child_at_index(index):
            yield child


def tree(node):
    yield node
    for child in children(node):
        yield from tree(child)


def key(name):
    command("xdotool", "key", "--clearmodifiers", name)


def bounds(node):
    rect = node.get_component_iface().get_extents(Atspi.CoordType.WINDOW)
    return rect.x, rect.y, rect.width, rect.height


def inside_viewport(node, full_height=True):
    x, y, width, height = bounds(node)
    if not full_height:
        # A multiline preview can be taller than the viewport.
        height = min(height, HEIGHT // 3)
    return (
        x >= 0 and y >= 0 and width > 0 and height > 0
        and x + width <= WIDTH and y + height <= HEIGHT
    )


class Fixture:
    def __init__(self, process_id):
        def find_app():
            return next(
                (node for node in children(Atspi.get_desktop(0))
                 if node.get_process_id() == process_id and node.get_child_count()),
                None,
            )

        self.window = wait_for(
            lambda: command(
                "xdotool", "search", "--all", "--onlyvisible",
                "--pid", str(process_id), "--name", "^WindowDock$",
            ),
            "WindowDock did not open a window on Xvfb",
        )
        command("xdotool", "windowsize", "--sync", self.window, str(WIDTH), str(HEIGHT))
        command("xdotool", "windowactivate", "--sync", self.window)
        self.app = wait_for(find_app, "WindowDock did not register on the AT-SPI bus")

    def named(self, name, role):
        return next(
            (node for node in tree(self.app)
             if node.get_name() == name and node.get_role() == role),
            None,
        )

    def require(self, name, role):
        return wait_for(
            lambda: self.named(name, role),
            f"{role.value_nick} {name!r} missing from the AT-SPI tree",
        )

    def focus(self, name, role, direction="Tab", full_height=True):
        self.require(name, role)
        for _ in range(70):
            if (node := self.named(name, role)) and node.get_state_set().contains(Atspi.StateType.FOCUSED):
                wait_for(
                    lambda: inside_viewport(node, full_height),
                    f"Keyboard focus reached {name!r} at {bounds(node)} outside the visible viewport",
                    timeout=2,
                )
                return node
            key(direction)
            time.sleep(0.06)
        raise AssertionError(f"Could not reach {name!r} using {direction}")

    def activate(self, name, role, button="Return"):
        self.focus(name, role)
        key(button)


def check_keyboard(app, profile):
    role = Atspi.Role
    app.require("Rename tab", role.ENTRY)
    app.require("Find window…", role.ENTRY)
    app.require("Layout", role.COMBO_BOX)
    app.activate("New tab", role.PUSH_BUTTON)
    app.require("Tab 2", role.TOGGLE_BUTTON)
    app.focus("Rename tab", role.ENTRY)
    command("xdotool", "type", "Fixture workspace")
    app.activate("Rename tab", role.PUSH_BUTTON, "space")
    app.require("Fixture workspace", role.TOGGLE_BUTTON)
    app.activate("Layout area", role.PUSH_BUTTON)
    for label in ("Horizontal position (X)", "Vertical position (Y)", "Width", "Height"):
        app.require(label, role.SPIN_BUTTON)
    app.focus("Width", role.SPIN_BUTTON, "Shift+Tab")
    app.activate("Layout area", role.PUSH_BUTTON)

    last_window = f"Fixture terminal {FIXTURE_WINDOWS - 1:02}"
    app.activate(last_window, role.TOGGLE_BUTTON, "space")
    app.activate("Add windows to this tab", role.PUSH_BUTTON, "space")
    groups = profile / "groups.json"
    wait_for(
        lambda: groups.is_file() and last_window in groups.read_text(),
        "Keyboard activation did not save the selected window",
    )
    target = command("xdotool", "search", "--onlyvisible", "--name", f"^{last_window}$")
    app.activate(f"Open, {last_window}", role.PUSH_BUTTON)
    wait_for(lambda: command("xdotool", "getactivewindow") == target, "The named action focused the wrong window")
    command("xdotool", "windowactivate", "--sync", app.window)

    app.focus("Find window…", role.ENTRY)
    command("xdotool", "type", TWIN_TITLE)
    app.activate("Select visible", role.PUSH_BUTTON)
    app.activate("Add windows to this tab", role.PUSH_BUTTON)
    app.require(f"Open, {TWIN_TITLE} (2)", role.PUSH_BUTTON)
    app.require(f"Open, {TWIN_TITLE} (3)", role.PUSH_BUTTON)
    app.activate(f"Remove, {TWIN_TITLE} (2)", role.PUSH_BUTTON)
    app.require(f"Open, {TWIN_TITLE}", role.PUSH_BUTTON)

    app.activate("Projects", role.TOGGLE_BUTTON)
    app.activate("New project", role.PUSH_BUTTON)
    for label in ("Project", "Project command", "Program", "Arguments", "Working folder"):
        app.require(label, role.ENTRY)
    app.activate("Cancel", role.PUSH_BUTTON, "space")

    app.activate("Agent integrations", role.PUSH_BUTTON)
    app.focus("Working folder", role.ENTRY)
    project_dir = profile / "fixture-project"
    project_dir.mkdir()
    command("xdotool", "type", str(project_dir))
    app.activate("Preview", role.PUSH_BUTTON)
    app.focus("Preview", role.ENTRY, full_height=False)
    key("Tab")
    wait_for(
        lambda: app.require("Copy", role.PUSH_BUTTON).get_state_set().contains(Atspi.StateType.FOCUSED),
        "Tab did not leave the read-only hook preview",
    )

    app.activate("Diagnostics", role.TOGGLE_BUTTON)
    app.activate("Copy diagnostics", role.PUSH_BUTTON)
    app.activate("Agent activity", role.TOGGLE_BUTTON)


def check_language(app, catalog):
    role = Atspi.Role
    for key in ("MainWindowCommands.Workspaces", "MainWindowCommands.Projects",
                "Workflow.AgentActivity", "ProfileReset.Diagnostics"):
        assert inside_viewport(app.require(catalog[key], role.TOGGLE_BUTTON)), key
    app.require(catalog["MainWindowCommands.FindWindow"], role.ENTRY)
    app.require(catalog["WorkspaceSession.NewTab"], role.PUSH_BUTTON)
    app.activate(catalog["MainWindowCommands.Projects"], role.TOGGLE_BUTTON)
    app.focus(catalog["Platform.NewProject"], role.PUSH_BUTTON)


def run_fixture(executable, scratch):
    command(
        "gdbus", "call", "--session", "--dest", "org.a11y.Bus",
        "--object-path", "/org/a11y/bus", "--method", "org.freedesktop.DBus.Properties.Set",
        "org.a11y.Status", "ScreenReaderEnabled", "<true>",
    )
    Atspi.init()
    with contextlib.ExitStack() as processes:
        processes.enter_context(process(["openbox", "--sm-disable"], scratch / "openbox.log"))
        wait_for(
            lambda: "window id #" in command("xprop", "-root", "_NET_SUPPORTING_WM_CHECK"),
            "Openbox did not start",
        )
        guests = [
            processes.enter_context(process(
                ["xmessage", "-title", TWIN_TITLE if index < 2 else f"Fixture terminal {index:02}",
                 "WindowDock test window"],
                scratch / f"guest-{index}.log",
            ))
            for index in range(FIXTURE_WINDOWS)
        ]
        wait_for(
            lambda: len(command("xdotool", "search", "--onlyvisible", "--name", "^Fixture terminal").splitlines()) == FIXTURE_WINDOWS,
            "Test windows did not open",
        )
        for locale, environment_locale in LOCALES.items():
            profile = scratch / f"profile-{locale}"
            env = dict(os.environ, LANG=f"{environment_locale}.UTF-8")
            if locale == "zh-Hant":
                env.update(LANG="en_US.UTF-8", LC_MESSAGES=f"{environment_locale}.UTF-8")
            catalog = json.loads((CATALOGS / f"{locale}.json").read_text(encoding="utf-8"))
            with process([executable, "--data-dir", profile], scratch / f"{locale}.log", env=env) as child:
                app = Fixture(child.pid)
                check_language(app, catalog)
                if locale == "en":
                    app.activate("Workspaces", Atspi.Role.TOGGLE_BUTTON)
                    check_keyboard(app, profile)
                key("Alt+F4")
                assert child.wait(timeout=8) == 0
            print(f"{locale}: compact AT-SPI names and keyboard navigation passed", flush=True)
        assert all(child.poll() is None for child in guests)


def main():
    if len(sys.argv) not in (2, 3):
        raise SystemExit(f"Usage: {sys.argv[0]} path/to/windowdock")
    executable = Path(sys.argv[1]).resolve(strict=True)
    if len(sys.argv) == 3:
        scratch = Path(sys.argv[2])
        assert os.environ["XDG_RUNTIME_DIR"] == str(scratch / "runtime")
        run_fixture(executable, scratch)
        return
    with tempfile.TemporaryDirectory(prefix="windowdock-accessibility-") as directory:
        scratch = Path(directory)
        env = dict(os.environ, LIBGL_ALWAYS_SOFTWARE="1", XDG_SESSION_TYPE="x11",
                   GSETTINGS_BACKEND="memory", LANG="C.UTF-8")
        for variable in (
            "DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "SWAYSOCK",
            "DBUS_SESSION_BUS_ADDRESS", "DBUS_SESSION_BUS_PID", "AT_SPI_BUS_ADDRESS",
            "LC_ALL", "LC_MESSAGES", "WINDOWDOCK_LANGUAGE",
        ):
            env.pop(variable, None)
        for name in ("RUNTIME", "CONFIG", "DATA", "CACHE"):
            path = scratch / name.lower()
            path.mkdir(mode=0o700)
            env["XDG_RUNTIME_DIR" if name == "RUNTIME" else f"XDG_{name}_HOME"] = str(path)
        subprocess.run(
            ["xvfb-run", "-a", "-s", "-screen 0 1280x900x24 -nolisten tcp",
             "dbus-run-session", "--", sys.executable, __file__, executable, scratch],
            env=env, check=True,
        )


if __name__ == "__main__":
    main()
