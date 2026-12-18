"""Run on an empty X display with xvfb-run -a python -I tests/test_rust_window.py PATH.

A release AppImage also exercises the interactive install and portable choices.
"""

from contextlib import contextmanager
import ctypes
import filecmp
import functools
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time


def isolated_environment(directory):
    inherited = {key: value for key, value in os.environ.items()
                 if not key.startswith(("LONGSHOT_", "HOOKSHOT_", "HOS_", "APPIMAGE", "XDG_"))
                 and key not in ("APPDIR", "TARGET_APPIMAGE", "WAYLAND_DISPLAY", "FLATPAK_ID", "SNAP")}
    runtime = directory / "runtime"
    runtime.mkdir(mode=0o700)
    return dict(inherited, HOME=str(directory), XDG_DATA_HOME=str(directory / "data"),
                XDG_CONFIG_HOME=str(directory / "config"), XDG_CACHE_HOME=str(directory / "cache"),
                XDG_STATE_HOME=str(directory / "state"), XDG_RUNTIME_DIR=str(runtime),
                SLINT_BACKEND="winit-software", SLINT_SCALE_FACTOR="1", LC_ALL="C",
                LONGSHOT_LAUNCHER_NO_PREFETCH="1", APPIMAGE_EXTRACT_AND_RUN="1")


def visible_windows(env):
    result = subprocess.run(["xdotool", "search", "--onlyvisible", "--name", "^Longshot Launcher$"],
                            env=env, capture_output=True, text=True, check=False)
    if result.returncode not in (0, 1):
        raise RuntimeError(result.stderr)
    return result.stdout.splitlines()


def x(env, *args):
    return subprocess.check_output(["xdotool", *args], env=env, text=True, timeout=10)


def window_size(env, window):
    geometry = dict(line.split("=", 1) for line in
                    x(env, "getwindowgeometry", "--shell", window).splitlines())
    return int(geometry["WIDTH"]), int(geometry["HEIGHT"])


def wait_until(fn, description, timeout=30):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if result := fn():
            return result
        time.sleep(0.1)
    raise RuntimeError(f"Timed out waiting for {description}")


@contextmanager
def launch_download(executable, env, directory):
    # Installing hands control to a child. Keep both processes inside the fixture.
    process = subprocess.Popen([executable], env=env, cwd=directory, start_new_session=True)
    try:
        yield process
    finally:
        try:
            os.killpg(process.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        process.wait(timeout=15)


def exercise_install_choice(executable, directory, *, portable):
    env = isolated_environment(directory)
    downloads = directory / "Downloads"
    downloads.mkdir()
    source = downloads / executable.name
    shutil.copy2(executable, source)
    portable_root = downloads / "Longshot"
    standard_data = directory / "data/longshot"
    installed = standard_data / "LongshotLauncher.AppImage"
    menu = directory / "data/applications/longshot-launcher.desktop"
    profiles = (portable_root / "data" if portable else standard_data) / "profiles"

    def window_of_size(chooser):
        for window in visible_windows(env):
            try:
                width, _ = window_size(env, window)
            except subprocess.CalledProcessError:
                # The chooser can unmap between the two X11 calls.
                if window not in visible_windows(env):
                    continue
                raise
            if (width < 960) == chooser:
                return window
        return None

    def close_main(program):
        window = wait_until(lambda: window_of_size(False), "main launcher window")
        pid = x(env, "getwindowpid", window).strip()
        environment = Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
        assert os.fsencode(f"APPIMAGE={program}") in environment, "Wrong AppImage is running"
        wait_until(lambda: (profiles / "default/profile.json").is_file(), "default profile")
        width, _ = window_size(env, window)
        x(env, "windowmove", window, "0", "0")
        x(env, "mousemove", "--window", window, str(width - 32), "32", "click", "1")
        wait_until(lambda: not visible_windows(env), "launcher to close")

    with launch_download(source, env, directory) as app:
        window = wait_until(lambda: window_of_size(True), "first-launch chooser")
        x(env, "windowfocus", "--sync", window)
        x(env, "key", "Escape")
        assert app.wait(timeout=10) == 0
    assert not any(path.exists() for path in (portable_root, installed, menu, profiles))

    with launch_download(source, env, directory):
        window = wait_until(lambda: window_of_size(True), "chooser after dismissal")
        width, height = window_size(env, window)
        x(env, "windowmove", window, "0", "0")
        x(env, "mousemove", "--window", window, str(width - (155 if portable else 53)),
          str(height - 45), "click", "1")
        close_main(source if portable else installed)

    if portable:
        assert (portable_root / ".portable").is_file()
        assert (portable_root / "cache").is_dir()
        assert not any(path.exists() for path in (installed, menu, standard_data / "profiles"))
    else:
        assert filecmp.cmp(source, installed, shallow=False)
        assert str(installed) in menu.read_text()
        assert not portable_root.exists()

    if not portable:
        # Treat a signed older installation as a distinct file so startup of
        # the existing copy cannot accidentally satisfy this assertion.
        installed.write_text("#!/bin/sh\nexit 94\n")
        installed.with_name(installed.name + ".version").write_text("v1.3.1\n")
        with launch_download(source, env, directory):
            close_main(installed)
        assert filecmp.cmp(source, installed, shallow=False), "Opening the newer download did not upgrade the installation."

    # A second start must reuse the chosen profile and bypass the installer.
    # Starting the original download after installation must run the installed copy.
    profile = profiles / "default/profile.json"
    before = json.loads(profile.read_text())
    before["name"] = "Remembered test player"
    profile.write_text(json.dumps(before))
    for program in ([source] if portable else [source, installed]):
        with launch_download(program, env, directory):
            close_main(source if portable else installed)
        assert json.loads(profile.read_text()) == before


def check_published_upgrade(stable, candidate, directory):
    """Exercise first start with preferences actually written by the 1.3.1 AppImage."""
    name = "LongshotLauncher-v1.3.1-x86_64.AppImage"
    sums = Path(__file__).parent / "fixtures/release/v1.3.1/SHA256SUMS"
    expected = next(row.split()[0] for row in sums.read_text().splitlines() if row.split()[-1] == name)
    with stable.open("rb") as file:
        assert hashlib.file_digest(file, "sha256").hexdigest() == expected, "Expected the published 1.3.1 AppImage"
    env = isolated_environment(directory)
    data = directory / "data/longshot"
    data.mkdir(parents=True)
    installed = data / "LongshotLauncher.AppImage"
    shutil.copyfile(stable, installed)
    installed.chmod(0o755)
    with launch_download(installed, env, directory):
        wait_until(lambda: visible_windows(env), "published stable window")
    # The AppImage runtime exits before Avalonia finishes graceful shutdown.
    # The stable launcher's instance lock must be released before handoff.
    import fcntl
    def stable_closed():
        with (data / "launcher/launcher.lock").open("rb") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return False
            return not visible_windows(env)
    wait_until(stable_closed, "stable launcher shutdown")
    settings = data / "launcher/settings.json"
    previous_settings = settings.read_bytes()
    slot = Path("save/5a3c9e1f0b7d24680000000000000001/slot_00/progress.sav")
    original = data / "user" / slot
    original.parent.mkdir(parents=True, exist_ok=True)
    original.write_bytes(b"synthetic stable save")
    installed.rename(installed.with_suffix(".AppImage.old"))
    shutil.copyfile(candidate, installed)
    installed.chmod(0o755)
    with launch_download(installed, dict(env, APPIMAGE=str(installed)), directory):
        window = wait_until(lambda: next(iter(visible_windows(env)), None), "new launcher window")
        assert window_size(env, window)[0] >= 960, "The in-place upgrade reopened the install chooser"
        migrated = data / "profiles/default/saves" / slot
        wait_until(migrated.is_file, "copied stable save")
        assert migrated.read_bytes() == original.read_bytes()
        assert settings.read_bytes() == previous_settings
        assert not (installed.parent / "Longshot").exists()


def check_handoff(executable, directory):
    """The updater keeps the AppImage filename and puts the original beside it."""
    env = isolated_environment(directory)
    data = directory / "data/longshot"
    control = data / "launcher"
    control.mkdir(parents=True)
    previous = data / "user/save/5a3c9e1f0b7d24680000000000000001/slot_00/progress.sav"
    previous.parent.mkdir(parents=True)
    previous.write_bytes(b"synthetic stable save")
    old_settings = {"format": 2, "checkUpdates": False, "relistedLostBuilds": True,
                    "keptFolders": [], "keptFolderNames": []}
    (control / "settings.json").write_text(json.dumps(old_settings))
    fixture_version = directory / "Games/Longshot/stable"
    fixture_version.mkdir(parents=True)
    (control / "builds.json").write_text(json.dumps({
        "format": 1, "home": str(control),
        "builds": [{"id": "stable", "folder": str(fixture_version), "version": "v3.2.0",
                    "channel": "stable", "default": True}],
    }))
    with launch_download(executable, env, directory):
        window = wait_until(lambda: next(iter(visible_windows(env)), None), "upgraded launcher window")
        assert window_size(env, window)[0] >= 960, "An in-place upgrade reopened the install chooser."
        saved = data / "profiles/default/saves" / previous.relative_to(data / "user")
        wait_until(saved.is_file, "migrated stable save")
        assert saved.read_bytes() == previous.read_bytes()
        assert not (executable.parent / "Longshot").exists(), "The upgrade opened a new portable library."


def exercise_links(executable, directory, env, root, installation, window):
    """The registered handler and plain desktop argument both reach the existing window."""
    builder = installation / "Longshot.x86_64"
    calls = installation / "calls"
    builder.write_text(r"""#!/bin/sh
printf '%s\n' "$*" >> calls
case "$1 $6" in
  "info "*) echo '{"v":1,"type":"info","protocol":2,"capabilities":{"builder":["modpack"]}}' ;;
  "mod installed"|"mod search") echo '{"ok":true,"result":{"mods":[{"id":"demo/tracker","name":"Tracker"}]}}' ;;
  "mod source") echo '{"ok":true,"result":[{"name":"Longshot Mods","url":"https://releases.magicbean.dev/MagicBeanDev/LongshotMods/longshot-repo.json"}]}' ;;
  "modpack list") echo '{"ok":true,"result":{"packs":[]}}' ;;
  "modpack plan") echo '{"ok":true,"result":{"name":"Race","id":"demo/race","version":"1.0.0","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","mods":[],"resulting_mods":[]}}' ;;
  *) echo '{"ok":true,"result":{}}' ;;
esac
""")
    builder.chmod(0o755)
    profile = root / "profiles/default"
    source = "https://releases.magicbean.dev/MagicBeanDev/LongshotMods/longshot-repo.json"
    for args, command, match in [
            (["longshot://mod/demo/tracker"], "mod", f"search --fits --per-page 100 --page 0 --source {source} -- demo/tracker"),
            (["--open-content", "longshot://modpack/demo/race"], "modpack", f"plan demo/race --source {source}")]:
        subprocess.run([executable, *args], env=env, cwd=directory, check=True, timeout=30)
        expected = f"{command} --profile {profile} --output json {match}"
        wait_until(lambda: calls.exists() and expected in calls.read_text().splitlines(), expected)
        assert visible_windows(env) == [window]
    assert all(" install " not in line and " allow " not in line for line in calls.read_text().splitlines())


def window_bounds(env, window):
    geometry = dict(line.split("=", 1) for line in
                    x(env, "getwindowgeometry", "--shell", window).splitlines())
    return tuple(int(geometry[key]) for key in ("X", "Y", "WIDTH", "HEIGHT"))


class ConfigureEvent(ctypes.Structure):
    """Xlib's XConfigureEvent, padded to the size of its XEvent union."""
    _fields_ = [("type", ctypes.c_int), ("serial", ctypes.c_ulong), ("send_event", ctypes.c_int),
                ("display", ctypes.c_void_p), ("event", ctypes.c_ulong), ("window", ctypes.c_ulong),
                ("x", ctypes.c_int), ("y", ctypes.c_int), ("width", ctypes.c_int),
                ("height", ctypes.c_int), ("border_width", ctypes.c_int), ("above", ctypes.c_ulong),
                ("override_redirect", ctypes.c_int), ("pad", ctypes.c_long * 24)]


@functools.cache
def x_display(name):
    """Xlib and a connection kept until this script ends. Xvfb resets once its last client leaves, and a
    launcher started at that moment cannot connect."""
    xlib = ctypes.CDLL("libX11.so.6")
    xlib.XOpenDisplay.argtypes, xlib.XOpenDisplay.restype = [ctypes.c_char_p], ctypes.c_void_p
    xlib.XSendEvent.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_long,
                                ctypes.POINTER(ConfigureEvent)]
    xlib.XFlush.argtypes = [ctypes.c_void_p]
    display = xlib.XOpenDisplay(os.fsencode(name))
    assert display, "Cannot open the test display"
    return xlib, display


def move_like_window_manager(env, window, left, top):
    """Moves a window and tells it so, as ICCCM asks of a window manager: Xvfb has none, and winit
    reports a move only from that message."""
    x(env, "windowmove", "--sync", window, str(left), str(top))
    _, _, width, height = window_bounds(env, window)
    xlib, display = x_display(env["DISPLAY"])
    configure_notify, structure_notify_mask = 22, 1 << 17
    event = ConfigureEvent(type=configure_notify, event=int(window), window=int(window),
                           x=left, y=top, width=width, height=height)
    assert xlib.XSendEvent(display, int(window), 0, structure_notify_mask, ctypes.byref(event))
    xlib.XFlush(display)


def exercise_geometry(executable, directory, env, settings):
    """A moved and resized window reopens where it was, even when closed before the delayed save."""
    bounds = (90, 70, 1000, 620)
    left, top, width, height = map(str, bounds)
    opening = (20, 10, 1100, 700)
    stored = json.loads(settings.read_text())
    stored["window"] = dict(zip(("x", "y", "width", "height"), opening))
    settings.write_text(json.dumps(stored))

    with launch_download(executable, env, directory) as app:
        window = wait_until(lambda: next(iter(visible_windows(env)), None), "window to move")
        # The launcher follows the window once it has applied the bounds it opens with.
        wait_until(lambda: window_bounds(env, window) == opening, "the opening bounds")
        # Let startup's background work end: closing during it can lose the click or crash a graphics driver.
        time.sleep(1.5)
        # Stopped, the launcher finds the move, the resize and the click on Close queued together,
        # so it closes before the 500 ms save delay however slow this machine is.
        pid = int(x(env, "getwindowpid", window))
        os.kill(pid, signal.SIGSTOP)
        try:
            x(env, "windowmove", window, left, top, "windowsize", window, width, height)
            wait_until(lambda: window_bounds(env, window) == bounds, "the new bounds")
            x(env, "mousemove", "--window", window, str(bounds[2] - 32), "32", "click", "1")
        finally:
            os.kill(pid, signal.SIGCONT)
        assert app.wait(timeout=15) == 0

    def saved_bounds():
        saved = json.loads(settings.read_text())["window"]
        return tuple(saved[key] for key in ("x", "y", "width", "height"))

    assert saved_bounds() == bounds, "Closing did not save the new bounds"

    with launch_download(executable, env, directory) as app:
        window = wait_until(lambda: next(iter(visible_windows(env)), None), "relaunched window")
        wait_until(lambda: window_bounds(env, window) == bounds, "the restored bounds")
        time.sleep(1)
        assert window_bounds(env, window) == bounds, "The restored window moved again"
        # Left open, the launcher saves a move on its own, then a resize: neither waits for the close.
        live = (60, 40, *bounds[2:])
        move_like_window_manager(env, window, *live[:2])
        wait_until(lambda: saved_bounds() == live, "the move to be saved while open", timeout=10)
        live = (*live[:2], 1060, 660)
        x(env, "windowsize", window, *map(str, live[2:]))
        wait_until(lambda: saved_bounds() == live, "the resize to be saved while open", timeout=10)
        assert app.poll() is None and visible_windows(env) == [window]
        x(env, "mousemove", "--window", window, str(live[2] - 32), "32", "click", "1")
        assert app.wait(timeout=15) == 0
    assert saved_bounds() == live


def exercise(executable, directory, *, upgrading=False):
    root = directory / "launcher"
    root.mkdir()
    settings = root / "launcher-settings.json"
    prior = root / "settings.json"
    initial_settings = {"format": 2,
                       "defaultChannel": "stable", "checkUpdates": False, "fixture": 319}
    if upgrading:
        initial_settings.update(relistedLostBuilds=True, keptFolders=[], keptFolderNames=[])
        prior.write_text(json.dumps(initial_settings))
    else:
        settings.write_text(json.dumps(initial_settings))
    slot = Path("save/5a3c9e1f0b7d24680000000000000001/slot_00/progress.sav")
    previous = directory / "data/longshot/user" / slot
    previous.parent.mkdir(parents=True)
    previous.write_bytes(b"synthetic untouched external file")
    if upgrading:
        game = directory / "Games/Longshot/stable"
        mod = game / "mods/Forest/romfs/fixture.bin"
        mod.parent.mkdir(parents=True)
        mod.write_bytes(b"synthetic stable mod")
        entry = {"id": "stable-fixture", "name": "Longshot", "folder": str(game),
                 "version": "v3.2.0", "channel": "stable", "default": True}
        registry = {"format": 1, "home": str(root), "builds": [entry]}
        (root / "builds.json").write_text(json.dumps(registry))
    env = isolated_environment(directory)
    env["LONGSHOT_LAUNCHER_HOME"] = str(root)
    downloads = Path(env["HOME"]) / "Downloads"
    downloads.mkdir(exist_ok=True)
    with open(os.fsencode(downloads) + b"/game-\xff.nup", "wb"):
        pass
    headless = env.copy()
    headless.pop("DISPLAY", None)
    check = subprocess.run([executable, "--self-check"], capture_output=True, text=True,
                           env=headless, check=True, timeout=30)
    assert check.stdout.strip().startswith("LongshotLauncher "), check.stdout

    x_display(env["DISPLAY"])
    with subprocess.Popen([executable], env=env, cwd=directory) as app:
        try:
            deadline = time.monotonic() + 30
            while not (visible := visible_windows(env)):
                if app.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError(f"Window did not appear. Process status {app.poll()}")
                time.sleep(0.1)
            assert len(visible) == 1, visible
            window = visible[0]
            subprocess.run([executable], env=env, cwd=directory, check=True, timeout=30)
            # Wait until the first instance has processed the second one's focus request.
            deadline = time.monotonic() + 15
            while (root / "launcher.show").exists():
                if time.monotonic() >= deadline:
                    raise RuntimeError("The first launcher did not handle the second launch")
                time.sleep(0.05)
            assert visible_windows(env) == [window], "A second launch must reuse the open window"
            x(env, "windowmove", window, "0", "0")
            x(env, "windowfocus", "--sync", window)
            x(env, "key", "Escape")
            deadline = time.monotonic() + 5
            while not json.loads(settings.read_text()).get("setupVisited"):
                if time.monotonic() >= deadline:
                    raise RuntimeError("Leaving first-run setup did not return to the launcher")
                time.sleep(0.05)
            assert (root / "profiles/default").is_dir()
            assert json.loads(settings.read_text()).get("fixture") == (None if upgrading else 319)
            assert previous.read_bytes() == b"synthetic untouched external file"
            migrated = root / "profiles/default/saves" / slot
            if upgrading:
                assert json.loads(prior.read_text()) == initial_settings
                assert migrated.read_bytes() == previous.read_bytes()
                copies = list((root / "profiles/default/mods").rglob("fixture.bin"))
                assert len(copies) == 1 and copies[0].read_bytes() == b"synthetic stable mod"
                assert mod.read_bytes() == b"synthetic stable mod"
            else:
                assert not prior.exists()
                assert not migrated.exists()

            # The second process may have a different working directory.
            for name in ("first", "second"):
                installation = root / "versions" / name
                (installation / "builds/default").mkdir(parents=True)
                (installation / "Longshot.x86_64").touch()
                # A completed version is listed only after its record is published.
                record = {"format": 1, "id": name, "version": "v3.2.0"}
                (installation / "version.json").write_text(json.dumps(record))
                subprocess.run([executable, "--launch", str(installation.relative_to(directory))],
                               env=env, cwd=directory, check=True, timeout=30)
                profile = root / "profiles/default/profile.json"
                deadline = time.monotonic() + 10
                while json.loads(profile.read_text()).get("version") != name:
                    if time.monotonic() >= deadline:
                        raise RuntimeError(f"The existing window did not select {name}")
                    time.sleep(0.05)
                assert visible_windows(env) == [window]

            if not upgrading:
                exercise_links(executable, directory, env, root, installation, window)

            width, height = window_size(env, window)
            assert width >= 960 and height >= 560, (width, height)
            display_width, _ = map(int, x(env, "getdisplaygeometry").split())
            if display_width < width:
                # A small Xvfb screen can be narrower than the minimum window.
                # Bring its title-bar controls onto the display before clicking.
                x(env, "windowmove", "--sync", window, str(display_width - width), "0")
            x(env, "mousemove", "--window", window, str(width - 32), "32", "click", "1")
            assert app.wait(timeout=15) == 0
        finally:
            if app.poll() is None:
                app.kill()
    if not upgrading:
        exercise_geometry(executable, directory, env, settings)


if __name__ == "__main__":
    if sys.argv[1] == "--published-upgrade":
        with tempfile.TemporaryDirectory(prefix="longshot-published-upgrade-") as temporary:
            check_published_upgrade(Path(sys.argv[2]), Path(sys.argv[3]), Path(temporary))
        print("Verified upgrade of a home created by the published v1.3.1 launcher.")
        sys.exit(0)
    if sys.argv[1] == "--check-handoff":
        with tempfile.TemporaryDirectory(prefix="longshot-first-updated-start-") as temporary:
            check_handoff(Path(sys.argv[2]).resolve(strict=True), Path(temporary))
        print("Verified first start after the .NET updater swap opens the existing library.")
        sys.exit(0)
    executable = Path(sys.argv[1]).resolve(strict=True)
    if executable.suffix == ".AppImage":
        for portable in (True, False):
            with tempfile.TemporaryDirectory(prefix="longshot-install-choice-") as temporary:
                exercise_install_choice(executable, Path(temporary), portable=portable)
        print("Verified both first-launch choices, dismissal, data locations and relaunching each copy.")
        with tempfile.TemporaryDirectory(prefix="longshot-existing-home-") as temporary:
            directory = Path(temporary)
            download = directory / executable.name
            shutil.copy2(executable, download)
            assert not download.with_name(download.name + ".old").exists()
            check_handoff(download, directory)
        print("Verified an existing standard home opens without the updater backup.")
    with tempfile.TemporaryDirectory(prefix="longshot-ui-") as temporary:
        exercise(executable, Path(temporary))
    with tempfile.TemporaryDirectory(prefix="longshot-stable-upgrade-") as temporary:
        exercise(executable, Path(temporary), upgrading=True)
    print("Verified stable mods and saves migrate on upgrade and external saves stay untouched on a fresh install.")
    print("Passed headless self-check, native window, single instance, first-run navigation, profile initialization, untouched external data, close and restored window bounds.")
