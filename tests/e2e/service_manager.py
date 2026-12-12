#!/usr/bin/env python3
"""A stand-in for `systemctl --user` with one service, for the installer journeys.

`start` runs the launcher named by E2E_SERVICE_LAUNCHER as a child process in its
own session, `stop` ends it, and `show` and `is-active` report it. If the file
named by E2E_SERVICE_FAIL_START exists, the next `start` fails and removes it.
"""
import os
import signal
import shlex
import subprocess
import sys
import time

folder = os.environ["E2E_SERVICE_DIR"]
pid_file = f"{folder}/pid"


def pid():
    try:
        with open(pid_file) as f:
            value = int(f.read())
        with open(f"/proc/{value}/stat") as f:
            if f.read().rsplit(")", 1)[1].split()[0] == "Z":
                return 0
    except (OSError, ValueError):
        return 0
    return value


def start():
    marker = os.environ.get("E2E_SERVICE_FAIL_START")
    if marker and os.path.exists(marker):
        os.remove(marker)
        return 1
    if pid():
        return 0
    env = {k: v for k, v in os.environ.items() if not k.startswith(("E2E_", "HARKLIGHT_"))}
    if unit := os.environ.get("E2E_SERVICE_UNIT"):
        with open(unit) as f:
            for line in f:
                if line.startswith("ExecStart=:"):
                    argv = shlex.split(line.split("=:", 1)[1])
                elif line.startswith("Environment="):
                    key, value = shlex.split(line.split("=", 1)[1])[0].split("=", 1)
                    env[key] = value
        # Preserve the test service manager's state for self-uninstall.
        env.update(E2E_SERVICE_DIR=folder, E2E_SERVICE_UNIT=unit)
    else:
        argv = [os.environ["E2E_SERVICE_LAUNCHER"]]
    with open(f"{folder}/service.log", "a") as log:
        child = subprocess.Popen(argv, env=env, stdin=subprocess.DEVNULL,
                                 stdout=log, stderr=log, start_new_session=True, close_fds=True)
    with open(pid_file, "w") as f:
        f.write(str(child.pid))
    return 0


def stop():
    running = pid()
    for sig, wait in ((signal.SIGTERM, 60), (signal.SIGKILL, 10)):
        if not running or not pid():
            break
        try:
            os.killpg(running, sig)
        except ProcessLookupError:
            break
        end = time.monotonic() + wait
        while pid() and time.monotonic() < end:
            time.sleep(0.1)
    if os.path.exists(pid_file):
        os.remove(pid_file)
    return 0


def show(args):
    names = next(a.split("=", 1)[1] for a in args if a.startswith("--property=")).split(",")
    running = pid()
    values = {"ActiveState": "active" if running else "inactive",
              "SubState": "running" if running else "dead", "MainPID": str(running)}
    print("\n".join(values[n] for n in names))
    return 0


def main():
    args = [a for a in sys.argv[1:] if a != "--user"]
    verb = args[0]
    if verb == "start":
        return start()
    if verb == "restart":
        stop()
        return start()
    if verb == "stop":
        if "--no-block" in args:
            running = pid()
            if running:
                os.killpg(running, signal.SIGTERM)
            return 0
        return stop()
    if verb in ("enable", "disable", "daemon-reload"):
        return 0
    if verb in ("is-active", "status"):
        return 0 if pid() else 3
    if verb == "show":
        return show(args[1:])
    return 64


sys.exit(main())
