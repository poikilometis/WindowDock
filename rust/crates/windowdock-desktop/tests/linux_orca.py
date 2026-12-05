#!/usr/bin/env python3
"""Check real Orca utterances on a private desktop with a silent audio sink."""

import argparse
import contextlib
from html import unescape
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
from linux_accessibility import Atspi, Fixture, children, command, key, process, tree, wait_for


GUESTS = ("Cedar", "Juniper")
SPOKEN = re.compile(
    r"Command sent to output module:\s*\|(<speak\b.*?</speak>)\|", re.DOTALL,
)


def title(guest):
    return f"Fixture terminal {guest}"


def prompt(guest):
    return f"{guest} command prompt"


def guest_window(process_id, guest):
    return command(
        "xdotool", "search", "--all", "--onlyvisible", "--pid", str(process_id),
        "--name", f"^{title(guest)}$",
    )


def board_of(window):
    info = command("xwininfo", "-id", window, "-tree")
    match = re.search(r'Parent window id: (0x[0-9a-f]+) "WindowDock"', info)
    return match[1] if match else None


class Speech:
    def __init__(self, path):
        self.path = path

    def mark(self):
        return self.path.stat().st_size if self.path.is_file() else 0

    def messages(self, after):
        if not self.path.is_file():
            return []
        with self.path.open("rb") as stream:
            stream.seek(after)
            data = stream.read().decode("utf-8", errors="replace")
        # Match utterances forwarded to the real output module, not raw AT-SPI events.
        return [
            " ".join(unescape(re.sub(r"<[^>]+>", "", payload)).split())
            for payload in SPOKEN.findall(data)
        ]

    def expect(self, phrase, after):
        message = wait_for(
            lambda: next((text for text in self.messages(after)
                          if phrase.casefold() in text.casefold()), None),
            f"Orca did not send an utterance containing {phrase!r}",
            timeout=10,
        )
        print(f"Orca → {message}", flush=True)


def run_guest(guest):
    import gi

    gi.require_version("Gtk", "3.0")
    from gi.repository import Gtk

    window = Gtk.Window(title=title(guest))
    window.set_default_size(360, 170)
    window.connect("destroy", Gtk.main_quit)
    entry = Gtk.Entry()
    entry.get_accessible().set_name(prompt(guest))
    window.add(entry)
    window.show_all()
    entry.grab_focus()
    Gtk.main()


def speech_dispatcher(scratch, module_dir):
    config = scratch / "speech-config"
    logs = scratch / "speech-logs"
    modules = config / "modules"
    modules.mkdir(parents=True)
    logs.mkdir()
    (modules / "dummy.conf").touch()
    (config / "speechd.conf").write_text(
        'LogLevel 5\nAudioOutputMethod "alsa"\nAudioALSADevice "null"\n'
        'AddModule "dummy" "sd_dummy" "dummy.conf"\nDefaultModule dummy\n',
        encoding="utf-8",
    )
    alsa = scratch / "alsa.conf"
    alsa.write_text("pcm.null { type null }\npcm.default { type null }\n", encoding="utf-8")
    socket = scratch / "speech.sock"
    args = [
        "speech-dispatcher", "--run-single", "--config-dir", config,
        "--log-level", "5", "--log-dir", logs, "--communication-method", "unix_socket",
        "--socket-path", socket, "--pid-file", scratch / "speech.pid", "--timeout", "0",
    ]
    if module_dir is not None:
        args.extend(["--module-dir", module_dir])
    return args, dict(os.environ, ALSA_CONFIG_PATH=str(alsa)), socket, logs / "speech-dispatcher.log"


def check_workspace(app, speech, profile, guests):
    role = Atspi.Role
    windows = {guest: guest_window(pid, guest) for guest, pid in guests.items()}
    phase = speech.mark()
    app.focus("New tab", role.PUSH_BUTTON)
    speech.expect("New tab", phase)
    key("Return")
    phase = speech.mark()
    app.focus("Tab 2", role.TOGGLE_BUTTON)
    speech.expect("Tab 2", phase)
    phase = speech.mark()
    app.focus("Find window…", role.ENTRY)
    speech.expect("Find window", phase)
    for guest in GUESTS:
        phase = speech.mark()
        app.focus(title(guest), role.TOGGLE_BUTTON)
        speech.expect(title(guest), phase)
        key("space")
        wait_for(
            lambda: app.require(title(guest), role.TOGGLE_BUTTON).get_state_set()
            .contains(Atspi.StateType.PRESSED),
            f"{title(guest)} was not selected",
        )
    phase = speech.mark()
    app.focus("Add windows to this tab", role.PUSH_BUTTON)
    speech.expect("Add windows to this tab", phase)
    key("Return")
    groups = profile / "groups.json"
    wait_for(
        lambda: groups.is_file() and all(title(guest) in groups.read_text() for guest in GUESTS),
        "Adding the guests did not save both fixture windows",
    )
    phase = speech.mark()
    app.focus("Dock to board", role.PUSH_BUTTON)
    speech.expect("Dock to board", phase)
    key("Return")

    def attached_board():
        boards = {board_of(window) for window in windows.values()}
        return boards if len(boards) == 1 and None not in boards else None

    wait_for(attached_board, "Both fixture windows were not embedded in the same board")
    for guest in GUESTS:
        command("xdotool", "windowactivate", "--sync", app.window)
        caption = f"Open, {title(guest)}"
        phase = speech.mark()
        app.focus(caption, role.PUSH_BUTTON)
        speech.expect(caption, phase)
        phase = speech.mark()
        key("Return")
        speech.expect(prompt(guest), phase)
        key("a")
        wait_for(lambda: guest_text(guests[guest], guest) == "a",
                 f"Keyboard input did not reach the {guest} entry")
    command("xdotool", "windowactivate", "--sync", app.window)
    phase = speech.mark()
    app.focus("Return window to desktop", role.PUSH_BUTTON)
    speech.expect("Return window to desktop", phase)
    key("Return")
    wait_for(lambda: all(board_of(window) is None for window in windows.values()),
             "The GTK guests did not return to top-level windows")


def guest_text(process_id, guest):
    application = next(
        (node for node in children(Atspi.get_desktop(0)) if node.get_process_id() == process_id),
        None,
    )
    if application:
        for node in tree(application):
            if node.get_name() == prompt(guest):
                return Atspi.Text.get_text(node, 0, -1)
    return None


def start_sway(scratch, processes):
    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
    config = scratch / "sway.conf"
    config.write_text("xwayland disable\noutput * resolution 1280x900\n", encoding="utf-8")
    processes.enter_context(process(
        ["sway", "--config", config], scratch / "sway.log",
        env=dict(os.environ, WLR_BACKENDS="headless", WLR_RENDERER="pixman",
                 WLR_HEADLESS_OUTPUTS="1", WLR_LIBINPUT_NO_DEVICES="1"),
    ))
    for variable, pattern in (("WAYLAND_DISPLAY", "wayland-*"), ("SWAYSOCK", "sway-ipc.*.sock")):
        socket = wait_for(
            lambda: next((path for path in runtime.glob(pattern) if path.is_socket()), None),
            f"Sway did not open its private {variable} socket",
        )
        os.environ[variable] = str(socket)


def sway_message(*args):
    return command("swaymsg", "-s", os.environ["SWAYSOCK"], *args)


def sway_window(node, process_id):
    if node.get("pid") == process_id and node.get("name") == "WindowDock":
        return node["id"]
    for child in node.get("nodes", []) + node.get("floating_nodes", []):
        if window := sway_window(child, process_id):
            return window
    return None


def run_sway_workspace(executable, scratch, speech, processes):
    # Keep an actual keyboard on the otherwise device-free Wayland seat.
    processes.enter_context(process(["wtype", "-s", "60000"], scratch / "wtype.log"))
    wait_for(
        lambda: any(device.get("type") == "keyboard"
                    for seat in json.loads(sway_message("-t", "get_seats"))
                    for device in seat.get("devices", [])),
        "Sway did not register the private virtual keyboard",
    )
    child = processes.enter_context(process(
        [executable, "--language", "en", "--data-dir", scratch / "profile"], scratch / "windowdock.log",
    ))
    window = wait_for(
        lambda: sway_window(json.loads(sway_message("-t", "get_tree")), child.pid),
        "WindowDock did not open on the private Sway compositor",
    )
    sway_message(f"[con_id={window}] focus")
    app = wait_for(
        lambda: next((node for node in children(Atspi.get_desktop(0))
                      if node.get_process_id() == child.pid and node.get_child_count()), None),
        "WindowDock did not register on the private AT-SPI bus",
    )

    def speak_control(name, role):
        node = wait_for(
            lambda: next((item for item in tree(app)
                          if item.get_name() == name and item.get_role() == role), None),
            f"{name!r} missing from the Wayland accessibility tree",
        )
        phase = speech.mark()
        if node.get_state_set().contains(Atspi.StateType.FOCUSED):
            command("wtype", "-k", "Tab")

        def reached():
            if node.get_state_set().contains(Atspi.StateType.FOCUSED):
                return True
            command("wtype", "-k", "Tab")
            return False

        wait_for(reached, f"Keyboard navigation did not focus {name!r} on Sway")
        speech.expect(name, phase)

    speak_control("New tab", Atspi.Role.PUSH_BUTTON)
    command("wtype", "-k", "Return")
    speak_control("Tab 2", Atspi.Role.TOGGLE_BUTTON)
    speak_control("Projects", Atspi.Role.TOGGLE_BUTTON)
    command("wtype", "-k", "Return")
    speak_control("New project", Atspi.Role.PUSH_BUTTON)
    sway_message(f"[con_id={window}] kill")
    assert child.wait(timeout=8) == 0


def run_x11_workspace(executable, scratch, speech, processes):
    guests = {
        guest: processes.enter_context(process(
            [sys.executable, __file__, "--guest", guest], scratch / f"{guest}.log",
        )) for guest in GUESTS
    }
    for guest, guest_process in guests.items():
        wait_for(
            lambda: guest_window(guest_process.pid, guest),
            f"{title(guest)} did not appear on Xvfb",
        )
    profile = scratch / "profile"
    child = processes.enter_context(process(
        [executable, "--language", "en", "--data-dir", profile], scratch / "windowdock.log",
    ))
    app = Fixture(child.pid)
    check_workspace(
        app, speech, profile, {guest: guest_process.pid for guest, guest_process in guests.items()},
    )
    command("xdotool", "windowactivate", "--sync", app.window)
    key("Alt+F4")
    assert child.wait(timeout=8) == 0
    assert all(guest_process.poll() is None for guest_process in guests.values())


def run_fixture(executable, scratch, module_dir, sway):
    speech_args, speech_env, socket, speech_log = speech_dispatcher(scratch, module_dir)
    speech = Speech(speech_log)
    try:
        with contextlib.ExitStack() as processes:
            if sway:
                start_sway(scratch, processes)
                speech_env.update(WAYLAND_DISPLAY=os.environ["WAYLAND_DISPLAY"])
            command(
                "gdbus", "call", "--session", "--dest", "org.a11y.Bus",
                "--object-path", "/org/a11y/bus", "--method", "org.freedesktop.DBus.Properties.Set",
                "org.a11y.Status", "ScreenReaderEnabled", "<true>",
            )
            Atspi.init()
            if not sway:
                processes.enter_context(process(["openbox", "--sm-disable"], scratch / "openbox.log"))
                wait_for(
                    lambda: "window id #" in command("xprop", "-root", "_NET_SUPPORTING_WM_CHECK"),
                    "Openbox did not start",
                )
            processes.enter_context(process(speech_args, scratch / "speechd.log", env=speech_env))
            wait_for(socket.is_socket, "Private Speech Dispatcher socket did not open")
            address = f"unix_socket:{socket}"
            orca = processes.enter_context(process(
                ["orca", f"--debug-file={scratch / 'orca-debug.log'}"], scratch / "orca.log",
                env=dict(speech_env, SPEECHD_ADDRESS=address),
            ))
            wait_for(lambda: speech.messages(0), "Orca never sent its startup utterance")
            if sway:
                run_sway_workspace(executable, scratch, speech, processes)
            else:
                run_x11_workspace(executable, scratch, speech, processes)
            assert orca.poll() is None
    except Exception:
        print(f"Most recent utterances: {speech.messages(0)[-25:]}", file=sys.stderr)
        for log in (speech_log, scratch / "orca-debug.log"):
            if log.is_file():
                print("\n".join(log.read_text(errors="replace").splitlines()[-25:]), file=sys.stderr)
        raise


def main():
    if len(sys.argv) == 3 and sys.argv[1] == "--guest" and sys.argv[2] in GUESTS:
        assert os.environ.get("WINDOWDOCK_ORCA_FIXTURE")
        run_guest(sys.argv[2])
        return
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path)
    parser.add_argument("--speech-module-dir", type=Path)
    parser.add_argument("--sway", action="store_true", help="Use a private headless Sway compositor with wtype")
    parser.add_argument("--private-session", type=Path, help=argparse.SUPPRESS)
    options = parser.parse_args()
    executable = options.executable.resolve(strict=True)
    if scratch := options.private_session:
        assert os.environ["WINDOWDOCK_ORCA_FIXTURE"] == str(scratch)
        run_fixture(executable, scratch, options.speech_module_dir, options.sway)
        return
    with tempfile.TemporaryDirectory(prefix="windowdock-orca-") as directory:
        scratch = Path(directory)
        session_type = "wayland" if options.sway else "x11"
        env = dict(os.environ, GSETTINGS_BACKEND="memory", LANG="C.UTF-8", GDK_BACKEND=session_type,
                   XDG_SESSION_TYPE=session_type, LIBGL_ALWAYS_SOFTWARE="1", WINDOWDOCK_ORCA_FIXTURE=directory,
                   PULSE_SERVER=f"unix:{scratch}/no-audio", PIPEWIRE_RUNTIME_DIR=str(scratch / "runtime_dir"))
        for variable in (
            "DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "SWAYSOCK",
            "DBUS_SESSION_BUS_ADDRESS", "DBUS_SESSION_BUS_PID", "AT_SPI_BUS_ADDRESS",
            "LC_ALL", "LC_MESSAGES", "SPEECHD_ADDRESS", "NO_AT_BRIDGE",
        ):
            env.pop(variable, None)
        for name in ("RUNTIME_DIR", "CONFIG_HOME", "DATA_HOME", "CACHE_HOME"):
            path = scratch / name.lower()
            path.mkdir(mode=0o700)
            env[f"XDG_{name}"] = str(path)
        session = ["dbus-run-session", "--", sys.executable, __file__, *sys.argv[1:],
                   "--private-session", scratch]
        if not options.sway:
            session[:0] = ["xvfb-run", "-a", "-s", "-screen 0 1280x960x24 -nolisten tcp"]
        subprocess.run(session, env=env, check=True)


if __name__ == "__main__":
    main()
