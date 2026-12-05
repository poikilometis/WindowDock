#!/usr/bin/env python3
"""Measure input-to-pixel repaint on a private X11 desktop. Results are milliseconds."""

import argparse
import contextlib
import ctypes as c
import json
import math
import mmap
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from linux_accessibility import Atspi, Fixture, command, key, process, wait_for


SCREEN = (2560, 1440)
POLL_SECONDS = 0.001
TIMEOUT_SECONDS = 5
NORMAL_WIDTH, WIDE_WIDTH = 1100, 1252
Window = c.c_ulong
Display = c.c_void_p
UInt = c.c_uint
Int = c.c_int


class EventHeader(c.Structure):
    _fields_ = [
        ("type", Int), ("serial", c.c_ulong), ("synthetic", Int),
        ("display", Display), ("window", Window),
    ]


class Event(c.Union):
    _fields_ = [("header", EventHeader), ("padding", c.c_long * 24)]


def bind(library, name, result, *arguments):
    function = getattr(library, name)
    function.restype = result
    function.argtypes = arguments
    return function


class X11:
    def __init__(self):
        xlib = c.CDLL("libX11.so.6")
        window_pointer = c.POINTER(Window)
        int_pointer = c.POINTER(Int)
        uint_pointer = c.POINTER(UInt)
        self.api = xlib
        definitions = (
            ("XOpenDisplay", Display, c.c_char_p),
            ("XCloseDisplay", Int, Display),
            ("XDefaultRootWindow", Window, Display),
            ("XCreateSimpleWindow", Window, Display, Window, Int, Int, UInt, UInt, UInt, c.c_ulong, c.c_ulong),
            ("XStoreName", Int, Display, Window, c.c_char_p),
            ("XSelectInput", Int, Display, Window, c.c_long),
            ("XMapWindow", Int, Display, Window),
            ("XCreateGC", c.c_void_p, Display, Window, c.c_ulong, c.c_void_p),
            ("XCreatePixmap", Window, Display, Window, UInt, UInt, UInt),
            ("XFreePixmap", Int, Display, Window),
            ("XSetForeground", Int, Display, c.c_void_p, c.c_ulong),
            ("XFillRectangle", Int, Display, Window, c.c_void_p, Int, Int, UInt, UInt),
            ("XDrawString", Int, Display, Window, c.c_void_p, Int, Int, c.c_char_p, Int),
            ("XCopyArea", Int, Display, Window, Window, c.c_void_p, Int, Int, UInt, UInt, Int, Int),
            ("XNextEvent", Int, Display, c.POINTER(Event)),
            ("XFlush", Int, Display),
            ("XGetGeometry", Int, Display, Window, window_pointer, int_pointer, int_pointer,
             uint_pointer, uint_pointer, uint_pointer, uint_pointer),
            ("XQueryTree", Int, Display, Window, window_pointer, window_pointer,
             c.POINTER(window_pointer), uint_pointer),
            ("XFree", Int, c.c_void_p),
            ("XTranslateCoordinates", Int, Display, Window, Window, Int, Int, int_pointer,
             int_pointer, window_pointer),
            ("XGetImage", c.c_void_p, Display, Window, Int, Int, UInt, UInt, c.c_ulong, Int),
            ("XGetPixel", c.c_ulong, c.c_void_p, Int, Int),
            ("XDestroyImage", Int, c.c_void_p),
            ("XInternAtom", c.c_ulong, Display, c.c_char_p, Int),
            ("XGetSelectionOwner", Window, Display, c.c_ulong),
            ("XStringToKeysym", c.c_ulong, c.c_char_p),
            ("XKeysymToKeycode", c.c_ubyte, Display, c.c_ulong),
        )
        for definition in definitions:
            bind(xlib, *definition)
        self.connection = xlib.XOpenDisplay(None)
        if not self.connection:
            raise RuntimeError("Could not open the private Xvfb display")
        self.root = xlib.XDefaultRootWindow(self.connection)
        self.readback = self.root

    def close(self):
        self.api.XCloseDisplay(self.connection)

    def capture_compositor(self):
        selection = self.api.XInternAtom(self.connection, b"_NET_WM_CM_S0", False)
        wait_for(
            lambda: self.api.XGetSelectionOwner(self.connection, selection),
            "Picom never took ownership of the compositor selection",
        )
        composite = c.CDLL("libXcomposite.so.1")
        overlay_window = bind(composite, "XCompositeGetOverlayWindow", Window, Display, Window)
        self.readback = overlay_window(self.connection, self.root)
        assert self.readback and self.readback != self.root

    def input(self, keysym):
        xtest = c.CDLL("libXtst.so.6")
        fake_key = bind(xtest, "XTestFakeKeyEvent", Int, Display, UInt, Int, c.c_ulong)
        code = self.api.XKeysymToKeycode(self.connection, self.api.XStringToKeysym(keysym))
        assert code

        def inject():
            assert fake_key(self.connection, code, True, 0)
            assert fake_key(self.connection, code, False, 0)
            self.api.XFlush(self.connection)

        return inject

    def size(self, window):
        root = Window()
        x, y = Int(), Int()
        width, height, border, depth = UInt(), UInt(), UInt(), UInt()
        assert self.api.XGetGeometry(
            self.connection, window, c.byref(root), c.byref(x), c.byref(y),
            c.byref(width), c.byref(height), c.byref(border), c.byref(depth),
        )
        return width.value, height.value

    def parent(self, window):
        root, parent = Window(), Window()
        children, count = c.POINTER(Window)(), UInt()
        assert self.api.XQueryTree(
            self.connection, window, c.byref(root), c.byref(parent), c.byref(children), c.byref(count),
        )
        if children:
            self.api.XFree(children)
        return parent.value

    def position(self, window, x, y):
        screen_x, screen_y, child = Int(), Int(), Window()
        assert self.api.XTranslateCoordinates(
            self.connection, window, self.root, x, y, c.byref(screen_x),
            c.byref(screen_y), c.byref(child),
        )
        return screen_x.value, screen_y.value

    def pixels(self, x, y, count=1):
        assert 0 <= x <= SCREEN[0] - count and 0 <= y < SCREEN[1], (x, y)
        image = self.api.XGetImage(self.connection, self.readback, x, y, count, 1, ~0, 2)
        assert image, "XGetImage could not read the screen pixels"
        try:
            return tuple(self.api.XGetPixel(image, offset, 0) & 0xFFFFFF for offset in range(count))
        finally:
            self.api.XDestroyImage(image)


def title(index):
    return f"Paint terminal {index:02}"


def paint_marker(index, generation, width, height):
    return 0x800000 | (generation << 4) | index, (width << 12) | height


def redraw(display, graphics, window, index, generation):
    api, connection = display.api, display.connection
    width, height = display.size(window)
    buffer = api.XCreatePixmap(connection, window, width, height, 24)
    api.XSetForeground(connection, graphics, 0x141A23)
    api.XFillRectangle(connection, buffer, graphics, 0, 0, width, height)
    api.XSetForeground(connection, graphics, 0xE2E9F1)
    for row, y in enumerate(range(14, height, 14)):
        text = f"agent {index:02} [{row:03}] running task in the workspace".encode()
        api.XDrawString(connection, buffer, graphics, 4, y, text, min(len(text), width // 8))
    # The generation and exact size become visible only when the full frame is copied.
    for offset, pixel in enumerate(paint_marker(index, generation, width, height)):
        api.XSetForeground(connection, graphics, pixel)
        api.XFillRectangle(connection, buffer, graphics, width // 2 + offset, height // 2, 1, 1)
    api.XCopyArea(connection, buffer, window, graphics, 0, 0, width, height, 0, 0)
    api.XFreePixmap(connection, buffer)
    api.XFlush(connection)


def paint_fixtures(count, scratch):
    with contextlib.ExitStack() as stack:
        display = stack.enter_context(contextlib.closing(X11()))
        epoch_file = stack.enter_context((scratch / "epoch").open("rb"))
        epoch = stack.enter_context(mmap.mmap(epoch_file.fileno(), 2, access=mmap.ACCESS_READ))
        api, connection, root = display.api, display.connection, display.root
        graphics = api.XCreateGC(connection, root, 0, None)
        windows = {}
        for index in range(count):
            window = api.XCreateSimpleWindow(
                connection, root, 20 + 212 * (index % 6), 800 + 150 * (index // 6),
                207, 142, 0, 0, 0,
            )
            api.XStoreName(connection, window, title(index).encode())
            api.XSelectInput(connection, window, (1 << 15) | (1 << 17))  # Exposure and StructureNotify
            api.XMapWindow(connection, window)
            windows[window] = index
        api.XFlush(connection)
        print(json.dumps(list(windows)), flush=True)

        event = Event()
        while True:
            api.XNextEvent(connection, c.byref(event))
            window = event.header.window
            # Expose, MapNotify, ReparentNotify, and ConfigureNotify can all require repaint.
            if window in windows and event.header.type in (12, 19, 21, 22):
                redraw(display, graphics, window, windows[window], int.from_bytes(epoch, "little"))


def focus(node):
    assert node.get_component_iface().grab_focus(), node.get_name()
    wait_for(
        lambda: node.get_state_set().contains(Atspi.StateType.FOCUSED),
        f"Could not focus {node.get_name()!r}",
    )


def action(node):
    assert node.get_action_iface().do_action(0), node.get_name()


def observed(inject, painted, description):
    start = time.perf_counter_ns()
    inject()
    while (time.perf_counter_ns() - start) < TIMEOUT_SECONDS * 1_000_000_000:
        if painted(start):
            return (time.perf_counter_ns() - start) / 1_000_000
        time.sleep(POLL_SECONDS)
    raise AssertionError(f"Timed out waiting for {description}")


def select_samples(app, display, count):
    candidate = app.require(title(0), Atspi.Role.TOGGLE_BUTTON)
    focus(candidate)
    rectangle = candidate.get_component_iface().get_extents(Atspi.CoordType.WINDOW)
    point = display.position(int(app.window), rectangle.x + rectangle.width - 8,
                             rectangle.y + rectangle.height // 2)
    press = display.input(b"space")
    unselected = display.pixels(*point)
    samples = []
    for _ in range(count):
        samples.append(observed(press, lambda _: display.pixels(*point) != unselected, "selection paint"))
        wait_for(
            lambda: candidate.get_state_set().contains(Atspi.StateType.PRESSED),
            "The changed pixels did not correspond to a selected window",
        )
        observed(press, lambda _: display.pixels(*point) == unselected, "selection reset")
    return samples


def change_width(control, width):
    value = control.get_value_iface()
    if round(value.get_current_value()) != width:
        assert value.set_current_value(float(width)), "Could not set the board width"
        wait_for(lambda: round(value.get_current_value()) == width, "Board width did not change")


def paint_batch(display, windows, press, was_docked, expected_width, generation):
    initial = {window: (display.parent(window), display.size(window)) for window in windows}
    pending = dict(zip(windows, range(len(windows)), strict=True))
    first = None

    def painted(start):
        nonlocal first
        for window, index in list(pending.items()):
            old_parent, old_size = initial[window]
            parent = display.parent(window)
            if (parent == old_parent) != was_docked:
                continue
            width, height = size = display.size(window)
            if size == old_size:
                continue
            x, y = display.position(window, width // 2, height // 2)
            if not (0 <= x <= SCREEN[0] - 2 and 0 <= y < SCREEN[1]):
                continue
            if display.pixels(x, y, 2) == paint_marker(index, generation, width, height):
                pending.pop(window)
                if first is None:
                    first = (time.perf_counter_ns() - start) / 1_000_000
        return not pending and display.size(display.parent(windows[0]))[0] == expected_width

    total = observed(press, painted, "all fixture windows to repaint")
    assert first is not None
    parent = display.parent(windows[0])
    assert all(display.parent(window) == parent for window in windows), "Fixture windows must share the board"
    return first, total


def profile_workspace(app, process_id, display, profile, windows, samples, warmup, epoch):
    role = Atspi.Role
    result = {"select": select_samples(app, display, samples + warmup)}
    action(app.require("Select visible", role.PUSH_BUTTON))
    add_windows = app.require("Add windows to this tab", role.PUSH_BUTTON)
    wait_for(
        lambda: add_windows.get_state_set().contains(Atspi.StateType.ENABLED),
        "The fixture windows could not be selected",
    )
    action(add_windows)
    groups = profile / "groups.json"
    wait_for(
        lambda: groups.is_file() and all(title(index) in groups.read_text() for index in range(len(windows))),
        "Saving the fixture workspace did not include every window",
    )
    action(app.require("Layout area", role.PUSH_BUTTON))
    width = app.require("Width", role.SPIN_BUTTON)
    dock = app.require("Dock to board", role.PUSH_BUTTON)
    restore = app.require("Return window to desktop", role.PUSH_BUTTON)
    original_size = {window: display.size(window) for window in windows}
    press = display.input(b"Return")
    result.update(dock_first=[], dock_all=[], resize_first=[], resize_all=[])
    for cycle in range(samples + warmup):
        change_width(width, NORMAL_WIDTH)
        command("xdotool", "windowactivate", "--sync", app.window)
        focus(dock)
        generation = 2 * cycle + 1
        epoch[:] = generation.to_bytes(2, "little")
        first, total = paint_batch(display, windows, press, False, NORMAL_WIDTH, generation)
        board = display.parent(windows[0])
        assert command("xprop", "-id", hex(board), "_NET_WM_PID").endswith(f"= {process_id}")
        result["dock_first"].append(first)
        result["dock_all"].append(total)

        change_width(width, WIDE_WIDTH)
        command("xdotool", "windowactivate", "--sync", app.window)
        focus(dock)
        generation += 1
        epoch[:] = generation.to_bytes(2, "little")
        first, total = paint_batch(display, windows, press, True, WIDE_WIDTH, generation)
        result["resize_first"].append(first)
        result["resize_all"].append(total)

        action(restore)
        wait_for(
            lambda: all(display.parent(window) != board and display.size(window) == original_size[window]
                        for window in windows),
            "WindowDock did not restore the fixture windows before the next sample",
        )
    return {stage: values[warmup:] for stage, values in result.items()}


def run_fixture(options, scratch):
    command(
        "gdbus", "call", "--session", "--dest", "org.a11y.Bus",
        "--object-path", "/org/a11y/bus", "--method", "org.freedesktop.DBus.Properties.Set",
        "org.a11y.Status", "ScreenReaderEnabled", "<true>",
    )
    Atspi.init()
    with contextlib.ExitStack() as processes, contextlib.closing(X11()) as display:
        processes.enter_context(process(["openbox", "--sm-disable"], scratch / "openbox.log"))
        wait_for(
            lambda: "window id #" in command("xprop", "-root", "_NET_SUPPORTING_WM_CHECK"),
            "Openbox did not start",
        )
        if options.compositor == "picom":
            config = scratch / "picom.conf"
            config.write_text('backend = "xrender";\nvsync = false;\nshadow = false;\nfading = false;\n')
            processes.enter_context(process(["picom", "--config", config], scratch / "picom.log"))
            display.capture_compositor()
        log = scratch / "paint.log"
        epoch_path = scratch / "epoch"
        epoch_path.write_bytes(b"\x00\x00")
        epoch_file = processes.enter_context(epoch_path.open("r+b"))
        epoch = processes.enter_context(mmap.mmap(epoch_file.fileno(), 2))
        painter = processes.enter_context(process(
            [sys.executable, __file__, "--paint", str(options.windows)], log,
        ))
        wait_for(
            lambda: len(command("xdotool", "search", "--onlyvisible", "--name", "^Paint terminal").splitlines())
            == options.windows,
            "Fixture windows did not map",
        )
        windows = json.loads(log.read_text().splitlines()[0])
        profile = scratch / "profile"
        child = processes.enter_context(process(
            [options.executable, "--language", "en", "--data-dir", profile], scratch / "windowdock.log",
        ))
        app = Fixture(child.pid)
        command("xdotool", "windowsize", "--sync", app.window, "550", "650")
        command("xdotool", "windowmove", "--sync", app.window, "1950", "30")
        measurements = profile_workspace(
            app, child.pid, display, profile, windows, options.samples, options.warmup, epoch,
        )
        command("xdotool", "windowactivate", "--sync", app.window)
        key("Alt+F4")
        assert child.wait(timeout=8) == 0
        assert painter.poll() is None
    return {
        "compositor": options.compositor, "windows": options.windows, "screen": SCREEN,
        "warmup": options.warmup, "poll_interval_ms": POLL_SECONDS * 1000,
        "guest_marker": "generation, fixture and exact drawable size",
        "measurements": {
            stage: {"p50_ms": statistics.median(values),
                    "p95_ms": sorted(values)[math.ceil(.95 * len(values)) - 1],
                    "samples_ms": values}
            for stage, values in measurements.items()
        },
    }


def private_display():
    if not os.environ.get("WINDOWDOCK_REPAINT_DISPLAY") or not os.environ.get("DISPLAY"):
        raise SystemExit("Internal benchmark mode requires its private Xvfb session")
    return Path(os.environ["WINDOWDOCK_REPAINT_DISPLAY"])


def main():
    if len(sys.argv) == 3 and sys.argv[1] == "--paint":
        paint_fixtures(int(sys.argv[2]), private_display())
        return
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path)
    parser.add_argument("--windows", type=int, default=8, metavar="2-12")
    parser.add_argument("--samples", type=int, default=30)
    parser.add_argument("--warmup", type=int, default=4)
    parser.add_argument("--compositor", choices=("none", "picom"), default="none")
    parser.add_argument("--private-session", type=Path, help=argparse.SUPPRESS)
    options = parser.parse_args()
    if not 2 <= options.windows <= 12 or options.samples < 1 or options.warmup < 0:
        parser.error("Use 2 to 12 windows, at least one sample and a nonnegative warmup")
    if options.samples + options.warmup > 32_767:
        parser.error("At most 32,767 iterations can be marked without reusing a generation")
    options.executable = options.executable.resolve(strict=True)
    if scratch := options.private_session:
        assert scratch == private_display()
        (scratch / "result.json").write_text(json.dumps(run_fixture(options, scratch)), encoding="utf-8")
        return
    with tempfile.TemporaryDirectory(prefix="windowdock-repaint-") as directory:
        scratch = Path(directory)
        env = dict(os.environ, LIBGL_ALWAYS_SOFTWARE="1", XDG_SESSION_TYPE="x11",
                   GSETTINGS_BACKEND="memory", LANG="C.UTF-8", WINDOWDOCK_REPAINT_DISPLAY=directory)
        for variable in ("DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "SWAYSOCK",
                         "DBUS_SESSION_BUS_ADDRESS", "DBUS_SESSION_BUS_PID", "AT_SPI_BUS_ADDRESS"):
            env.pop(variable, None)
        for name in ("RUNTIME_DIR", "CONFIG_HOME", "DATA_HOME", "CACHE_HOME"):
            path = scratch / name.lower()
            path.mkdir(mode=0o700)
            env[f"XDG_{name}"] = str(path)
        subprocess.run(
            ["xvfb-run", "-a", "-s", f"-screen 0 {SCREEN[0]}x{SCREEN[1]}x24 -nolisten tcp",
             "dbus-run-session", "--", sys.executable, __file__, *sys.argv[1:],
             "--private-session", scratch],
            env=env, check=True, stdout=sys.stderr,
        )
        print((scratch / "result.json").read_text(encoding="utf-8"), flush=True)


if __name__ == "__main__":
    main()
