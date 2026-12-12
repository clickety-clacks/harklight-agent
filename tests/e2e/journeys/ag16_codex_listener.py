"""AG-16 The installed Codex listener routes real answers and Chat."""
import json
import os
from pathlib import Path
import shutil
import sys

from harness import wait_until

from . import DoesNotApply, Journey
from .ag12_owners import device_id
from .in01_install import command, SYSTEMCTL

INSTALLER = Path(__file__).resolve().parents[3] / "scripts/harklight-codex-listener.sh"


def run(j):
    if sys.platform != "linux":
        raise DoesNotApply("the service-manager stand-in exercises the Linux user unit")

    enrolled, phone = j.agent(), j.device()
    home = Path(j.home)
    data = home / ".local/share"
    state = home / ".local/state"
    config = home / ".config"
    account = data / "harklight-agent/accounts/codex/identity"
    shutil.copytree(enrolled.env["HARKLIGHT_IDENTITY_DIR"], account)
    shutil.copyfile(enrolled.env["HARKLIGHT_CA_FILE"], account / "invitation-ca.pem")
    server_path = account / "server.json"
    server = json.loads(server_path.read_text())
    server["device_port"] = int(enrolled.env["HARKLIGHT_DEVICE_PORT"])
    server_path.write_text(json.dumps(server))
    agent = j.client(name="codex")
    named_agent = agent.with_env(HARKLIGHT_ACCOUNT="codex")
    sender = j.sender()
    first = j.send(named_agent, "--reply", sender=sender)
    second = j.send(named_agent, "--reply", sender=sender)

    bin_dir = home / "bin"
    bin_dir.mkdir()
    (bin_dir / "harklight-agent").symlink_to(agent.binary)
    (bin_dir / "systemctl").symlink_to(SYSTEMCTL)
    loginctl = bin_dir / "loginctl"
    loginctl.write_text("#!/bin/sh\nprintf 'yes\\n'\n")
    loginctl.chmod(0o700)
    scope = bin_dir / "systemd-run"
    scope.write_text('#!/bin/sh\nshift 3\nexec "$@"\n')
    scope.chmod(0o700)
    codex = bin_dir / "codex"
    codex.write_text("""#!/usr/bin/env python3
import os
from pathlib import Path
import sys

if sys.argv[1:] == ["app-server", "daemon", "start"]:
    sys.exit(0)
_, operation, target, thread, resume, message, text = sys.argv
assert (operation, target, resume, message) == ("queue", "--thread", "--resume", "--message")
with (Path(os.environ["HOME"]) / thread).open("a") as stream:
    stream.write(text + "\\n")
sys.exit(int(thread == "failing-thread"))
""")
    codex.chmod(0o700)
    unit = config / "systemd/user/harklight-codex-listener.service"
    listener = state / "harklight-codex-listener/listener"
    env = agent.environ()
    env.update(PATH=f"{bin_dir}:{env['PATH']}", XDG_CONFIG_HOME=str(config),
               E2E_SERVICE_DIR=j.work, E2E_SERVICE_UNIT=str(unit))
    j.stands_in.extend(["systemd and logind", "Codex CLI"])

    def listener_command(*args, script=listener):
        result = command(j, [script, *args], env)
        j.equal(result.returncode, 0, f"listener {args[0]} succeeds")

    def delivered(thread, session, text):
        def received():
            path = home / thread
            if not path.exists():
                return False
            output = path.read_text()
            return text in output and f"Harklight update for session {session}:" in output

        wait_until(received, f"{text} queued for {thread}")
        j.check(True, f"{text} arrived in {thread}")

    try:
        listener_command("install", script=INSTALLER)
        listener_command("status")
        listener_command("watch", "--session", first.session, "--thread", "failing-thread")
        listener_command("watch", "--session", second.session, "--thread", "second-thread")
        phone.ok("answer", "--item-id", first.item, "--request-revision", "1", "--comment", "first answer")
        delivered("failing-thread", first.session, "first answer")
        wait_until(lambda: "Codex delivery failed" in (Path(j.work) / "service.log").read_text(),
                   "the failed queue is logged")
        phone.ok("person-reply", "--item-id", second.item, "--text", "second Chat")
        delivered("second-thread", second.session, "second Chat")

        listener_command("watch", "--session", first.session, "--thread", "replacement-thread")
        # A second item in the original session avoids any closed-Chat window.
        replacement = j.send(named_agent, "--reply", sender=sender, session=first.session)
        phone.ok("person-reply", "--item-id", replacement.item, "--text", "replacement Chat")
        delivered("replacement-thread", first.session, "replacement Chat")

        listener_command("unwatch", "--session", first.session)
        phone.ok("person-reply", "--item-id", replacement.item, "--text", "unwatched Chat")
        phone.ok("person-reply", "--item-id", second.item, "--text", "another watched Chat")
        delivered("second-thread", second.session, "another watched Chat")
        j.check("unwatched Chat" not in (home / "replacement-thread").read_text(),
                "an unwatched conversation receives no more deliveries")
        listener_command("uninstall")
        j.check(not listener.exists() and not unit.exists(), "uninstall removes the unit and listener state")

        listener_command("install", script=INSTALLER)
        listener_command("watch", "--session", second.session, "--thread", "second-thread")
        phone.ok("person-reply", "--item-id", second.item, "--text", "before revocation")
        delivered("second-thread", second.session, "before revocation")
        j.fixture("owner", "revoke-device", "--device", device_id(enrolled))
        wait_until(lambda: not listener.exists() and not unit.exists(), "revocation removes listener and unit")
        j.check(True, "revocation removes the background listener")

        listener_command("install", script=INSTALLER)
        wait_until(lambda: not listener.exists() and not unit.exists(), "idle revoked listener removes itself")
        j.check(True, "the service cleans up a revoked identity even with no watches")
    finally:
        if unit.exists():
            listener_command("uninstall", script=INSTALLER)


JOURNEYS = [Journey("AG-16 Codex reply listener", ["feed"], run)]
