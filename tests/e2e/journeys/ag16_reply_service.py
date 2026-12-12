"""AG-16 Agent setup, automatic Codex routing, and connection cleanup."""
from contextlib import closing
import hashlib
import json
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
from uuid import uuid4

from harness import wait_until

from . import DoesNotApply, Journey
from .ag06_feed import lose_response
from .ag12_owners import device_id
from .in01_install import command


def run(j):
    if sys.platform != "linux":
        raise DoesNotApply("this journey stubs the Linux systemd user commands")

    main = j.agent()
    status, data = j.device_request(main, "GET", "/v2/agent/changes?after=0",
                                    headers={"Harklight-Ack2": "observe"})
    if status == 400 and data.get("field") == "harklight_ack2":
        raise DoesNotApply("Server predates connection-scoped observation")
    j.equal(status, 200, "the Server offers connection-scoped observation")
    other = j.agent("other")
    phone = j.device()
    home = Path(j.home)
    bin_dir = home / "bin"
    bin_dir.mkdir()
    config = home / "system-config"
    base = home / ".local/state/harklight-agent/reply-service"
    unit = config / "systemd/user/harklight-agent-replies.service"
    log = Path(j.path("service.log"))
    commands = Path(j.path("service-manager.log"))
    env = j.client().environ()
    env.update(PATH=f"{bin_dir}:{env['PATH']}", XDG_CONFIG_HOME=str(config))
    agent = j.client(name="service-client", env=env)

    def script(name, contents):
        path = bin_dir / name
        path.write_text(contents)
        path.chmod(0o700)

    script("systemctl", f'#!/bin/sh\nprintf "%s\\n" "$*" >> "{commands}"\n')
    script("loginctl", "#!/bin/sh\nprintf 'yes\\n'\n")
    script("systemd-run", '#!/bin/sh\nshift 3\nexec "$@"\n')
    broken = str(uuid4())
    script("codex", f'''#!/usr/bin/env python3
from pathlib import Path
import sys
if sys.argv[1:] == ["app-server", "daemon", "start"]:
    sys.exit(0)
_, operation, target, thread, resume, message, text = sys.argv
assert (operation, target, resume, message) == ("queue", "--thread", "--resume", "--message")
with (Path.home() / thread).open("a") as stream:
    stream.write(text + "\\n")
sys.exit(int(thread == "{broken}"))
''')
    j.stands_in.extend(["systemd and logind", "Codex CLI"])

    def enroll_as(name, enrolled):
        identity = home / ".local/share/harklight-agent/accounts" / name / "identity"
        shutil.copytree(enrolled.env["HARKLIGHT_IDENTITY_DIR"], identity)
        shutil.copyfile(enrolled.env["HARKLIGHT_CA_FILE"], identity / "invitation-ca.pem")
        server_file = identity / "server.json"
        server = json.loads(server_file.read_text())
        server["device_port"] = int(enrolled.env["HARKLIGHT_DEVICE_PORT"])
        server_file.write_text(json.dumps(server))
        named = agent.with_env(HARKLIGHT_ACCOUNT=name)
        j.equal(named.run("setup").code, 0, f"setup of {name} succeeds")
        j.check((base / "connections" / name).is_file(), f"setup enrolls {name} in the shared service")
        return named

    def delivered(thread, session, text):
        def received():
            path = home / thread
            if not path.exists():
                return False
            output = path.read_text()
            return text in output and f"Harklight update for session {session}:" in output

        wait_until(received, f"{text} queued for {thread}")
        j.check(True, f"{text} arrived in the originating Codex thread")

    def start_service(log_file):
        return subprocess.Popen([agent.binary, "service", "run"], env=agent.environ(),
                                stdin=subprocess.DEVNULL, stdout=log_file, stderr=log_file)

    codex = enroll_as("codex", main)
    secondary = enroll_as("local", other)
    j.check(unit.is_file() and f"restart {unit.name}" in commands.read_text(),
            "setup installs the user unit and starts the service")
    sender = j.sender()
    second_thread, third_thread = str(uuid4()), str(uuid4())
    first_sender = codex.with_env(CODEX_THREAD_ID=broken)
    second_sender = codex.with_env(CODEX_THREAD_ID=second_thread)
    third_sender = secondary.with_env(CODEX_THREAD_ID=third_thread)
    first = j.send(first_sender, "--reply", sender=sender)
    second = j.send(second_sender, "--reply", sender=sender)
    third = j.send(third_sender, "--reply", sender=sender)
    unrouted = j.send(codex, "--reply", sender=sender)
    with log.open("a") as log_file:
        process = start_service(log_file)
        try:
            phone.ok("answer", "--item-id", first.item, "--request-revision", "1", "--comment", "first answer")
            delivered(broken, first.session, "first answer")
            wait_until(lambda: "Could not deliver Harklight update" in log.read_text(), "failed queue is logged")

            phone.ok("person-reply", "--item-id", unrouted.item, "--text", "unrouted Chat")
            phone.ok("person-reply", "--item-id", second.item, "--text", "second Chat")
            phone.ok("person-reply", "--item-id", third.item, "--text", "third Chat")
            delivered(second_thread, second.session, "second Chat")
            delivered(third_thread, third.session, "third Chat")

            # Lose a committed send response, then let the reply reach the
            # service before the original sender learns its operation settled.
            _, faulty = j.through_proxy(main)
            through = second_sender.with_env(HARKLIGHT_DEVICE_PORT=str(faulty.port))
            retry_client = codex.with_env(HARKLIGHT_DEVICE_PORT=str(faulty.port))
            # Named accounts ignore inherited port overrides from other apps.
            override = ["--device-port", str(faulty.port)]
            title = j.unique("Unknown send")
            def found():
                return codex.ok("search", "--q", title)["items"]
            op = lose_response(j, faulty, through,
                               [*override, "send", "--session", "new", "--sender-id", sender,
                                "--type", "request", "--title", title, "--reply"],
                               found, "the Codex send")
            (request,) = found()
            phone.ok("answer", "--item-id", request["item_id"], "--request-revision", "1",
                     "--comment", "reply before send recovery")
            identity_scope = hashlib.sha256(device_id(main).encode()).hexdigest()
            journal = home / ".local/state/harklight-agent" / identity_scope / "journal.sqlite3"

            def captured():
                with closing(sqlite3.connect(journal)) as db:
                    return db.execute("SELECT 1 FROM wake_updates WHERE item = ?", (request["item_id"],)).fetchone()

            wait_until(captured, "the reply is durably captured before the send outcome is known")
            j.check("reply before send recovery" not in (home / second_thread).read_text(),
                    "an unsettled send does not register a wake target")
            recovered = retry_client.ok(*override, "retry", "--op-id", op)
            delivered(second_thread, recovered["session_handle"], "reply before send recovery")
            entries = phone.ok("item-get", "--item-id", unrouted.item, "--entries")["entries"]["entries"]
            entry = next(entry for entry in entries if entry.get("text") == "unrouted Chat")
            j.equal(entry["delivery"]["delivered"], False, "unrouted Chat remains available to its owner")

            replacement = j.send(second_sender, "--reply", sender=sender, session=first.session)
            phone.ok("person-reply", "--item-id", replacement.item, "--text", "replacement Chat")
            delivered(second_thread, first.session, "replacement Chat")
            codex.ok("session", "end", "--session", first.session)

            process.terminate()
            process.wait(timeout=10)
            phone.ok("person-reply", "--item-id", second.item, "--text", "offline Chat")
            process = start_service(log_file)
            delivered(second_thread, second.session, "offline Chat")

            j.fixture("owner", "revoke-device", "--device", device_id(main))
            wait_until(lambda: not (base / "connections/codex").exists(), "revoked connection leaves the service")
            j.check(unit.is_file(), "one connection's revocation preserves the shared service")
            phone.ok("person-reply", "--item-id", third.item, "--text", "after first revocation")
            delivered(third_thread, third.session, "after first revocation")
            j.fixture("owner", "revoke-device", "--device", device_id(other))
            wait_until(lambda: not unit.exists() and not base.exists(), "last revocation uninstalls the service")
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=10)
            if unit.exists():
                command(j, [agent.binary, "service", "uninstall"], env)


JOURNEYS = [Journey("AG-16 Agent reply service", ["feed"], run)]
