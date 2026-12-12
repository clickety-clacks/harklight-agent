"""AG-16 Agent setup, automatic Codex routing, and connection cleanup."""
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
from uuid import uuid4

from harness import wait_until
from proxy import DROP_REQUESTS, PASS

from . import DoesNotApply, Journey
from .ag06_feed import lose_response
from .ag09_shared_groups import make_group, start, theirs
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
    env.update(PATH=f"{bin_dir}:{env['PATH']}", XDG_CONFIG_HOME=str(config),
               CODEX_THREAD_ID="", CLAUDE_CODE_SESSION_ID="", CLAUDECODE="",
               CLAUDE_CONFIG_DIR=str(home / "claude-settings"), HARKLIGHT_HARNESS="")
    agent = j.client(name="service-client", env=env)

    def script(name, contents):
        path = bin_dir / name
        path.write_text(contents)
        path.chmod(0o700)

    script("systemctl", f'#!/bin/sh\nprintf "%s\\n" "$*" >> "{commands}"\n'
           'test "$FAIL_HARKLIGHT_SERVICE" != 1\n')
    script("loginctl", "#!/bin/sh\nprintf 'yes\\n'\n")
    script("systemd-run", '#!/bin/sh\nshift 3\nexec "$@"\n')
    broken = str(uuid4())
    script("codex", f'''#!/usr/bin/env python3
from pathlib import Path
import sys
import time
if sys.argv[1:] == ["app-server", "daemon", "start"]:
    sys.exit(0)
_, operation, target, thread, resume, message, text = sys.argv
assert (operation, target, resume, message) == ("queue", "--thread", "--resume", "--message")
with (Path.home() / thread).open("a") as stream:
    stream.write(text + "\\n")
if "group Chat" in text:
    while not (Path.home() / "release-codex-queue").exists():
        time.sleep(0.1)
sys.exit(int(thread == "{broken}"))
''')
    claude_activity = home / "claude-activity.json"
    claude_open, claude_closed = str(uuid4()), str(uuid4())
    claude_activity.write_text("unavailable")
    script("claude", f'''#!/usr/bin/env python3
import json
from pathlib import Path
import os
import sys

if sys.argv[1:] == ["agents", "--json"]:
    activity = Path({str(claude_activity)!r}).read_text()
    if activity == "unavailable":
        sys.exit(1)
    print(activity)
    sys.exit(0)
_, mode, resume, thread, text = sys.argv
assert (mode, resume) == ("--print", "--resume")
assert os.getcwd() == {str(Path.cwd())!r}
with (Path.home() / thread).open("a") as stream:
    stream.write(text + "\\n")
if "Claude declined after recording" in text:
    record = {{"type": "user", "message": {{"role": "user", "content": [{{"type": "text", "text": text}}]}}}}
    (Path.home() / "last-claude-prompt.json").write_text(json.dumps(record) + "\\n")
    sys.exit(1)
''')
    j.stands_in.extend(["systemd and logind", "Codex CLI", "Claude Code CLI"])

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
        j.check(True, f"{text} arrived in the originating conversation")

    def handed_chat(person, item, text, *flags):
        def handed():
            entries = person.ok("item-get", "--item-id", item, "--entries", *flags)["entries"]["entries"]
            return any(entry.get("text") == text and entry["delivery"].get("outcome") == "handed"
                       and entry["delivery"]["delivered"] for entry in entries)

        wait_until(handed, f"{text} has a precise handoff receipt")

    def start_service(log_file):
        return subprocess.Popen([agent.binary, "service", "run"], env=agent.environ(),
                                stdin=subprocess.DEVNULL, stdout=log_file, stderr=log_file)

    codex = enroll_as("codex", main)
    failed_setup = codex.with_env(FAIL_HARKLIGHT_SERVICE="1").run("setup")
    j.check("Automatic replies are unavailable." in failed_setup.err
            and "harklight-agent --account codex setup" in failed_setup.err
            and "harklight-agent --account codex read --session <session>" in failed_setup.err
            and "Harklight reply service started." not in failed_setup.out,
            "setup explains how to retry an install and catch up on replies")
    without_codex = codex.with_env(PATH=f"{bin_dir}:/usr/bin:/bin")
    stub_codex = bin_dir / "codex"
    saved_codex = bin_dir / "codex-fixture"
    stub_codex.rename(saved_codex)
    try:
        setup_without_codex = without_codex.run("setup")
        j.check("codex is not on PATH" in setup_without_codex.err
                and "Harklight reply service started." not in setup_without_codex.out,
                "setup reports missing Codex without claiming replies work")
        for client in (without_codex, agent.with_env(PATH=f"{bin_dir}:/usr/bin:/bin")):
            status_without_codex = client.run("service", "status")
            j.check(status_without_codex.code != 0 and "codex is not on PATH" in status_without_codex.err,
                    "service status reports the missing Codex executable")
    finally:
        saved_codex.rename(stub_codex)
    # Simulate an existing setup upgraded from the release before the service.
    j.equal(codex.run("service", "uninstall").code, 0, "remove the service without removing the account")
    (base.parent / "skill-version").write_text("0.0.1")
    codex.ok("journal-id")
    j.check((base / "connections" / "codex").is_file(),
            "the first command after upgrading an enrolled account installs the service")
    secondary = enroll_as("claude-code", other)
    older_claude_setup = secondary.run("setup")
    older_claude_status = secondary.run("service", "status")
    j.check("update Claude Code" in older_claude_setup.err
            and "read --session <session>" in older_claude_setup.err
            and "Harklight reply service started." not in older_claude_setup.out,
            "Claude Code setup explains how to update and read when active-session inspection is unavailable")
    j.check(older_claude_status.code != 0 and "update Claude Code" in older_claude_status.err,
            "Claude Code service status rejects unsupported activity inspection")
    claude_stub = bin_dir / "claude"
    saved_stub = bin_dir / "claude-fixture"
    claude_stub.rename(saved_stub)
    try:
        missing = secondary.with_env(PATH=f"{bin_dir}:/usr/bin:/bin")
        j.check("claude is not on PATH" in missing.run("setup").err,
                "setup reports when Claude Code is missing")
        j.check("claude is not on PATH" in missing.run("service", "status").err,
                "service status reports when Claude Code is missing")
    finally:
        saved_stub.rename(claude_stub)
    service_status = codex.run("service", "status")
    j.equal(service_status.code, 0, "status confirms the service and the selected Server")
    j.check("codex: Server supports automatic replies." in service_status.out,
            "status reports the selected account")
    j.check(f"Codex executable: {stub_codex}" in service_status.out,
            "status reports the Codex executable found on PATH")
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
    claude_first = j.send(codex.with_env(CODEX_THREAD_ID=second_thread,
                                        CLAUDE_CODE_SESSION_ID=claude_open, CLAUDECODE="1"),
                          "--reply", sender=sender)
    claude_second = j.send(secondary.with_env(CLAUDE_CODE_SESSION_ID=claude_closed), "--reply", sender=sender)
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
            handed_chat(phone, second.item, "second Chat")
            handed_chat(phone, third.item, "third Chat")
            j.equal(j.item(phone, unrouted.item)["availability"]["state"], "not_listening",
                    "the observation stream does not mark an unrouted conversation as listening")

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
            def handed_answer():
                message = codex.ok("message-get", "--item-id", request["item_id"])["message"]
                return message["terminal"].get("delivery", {}).get("outcome") == "handed"

            wait_until(handed_answer, "an answer is confirmed after reaching the Codex queue")
            entries = phone.ok("item-get", "--item-id", unrouted.item, "--entries")["entries"]["entries"]
            entry = next(entry for entry in entries if entry.get("text") == "unrouted Chat")
            j.equal(entry["delivery"]["delivered"], False,
                    "unrouted Chat remains available to its owner")

            phone.ok("person-reply", "--item-id", claude_first.item, "--text", "Claude held Chat")
            phone.ok("person-reply", "--item-id", claude_second.item, "--text", "Claude closed Chat")
            wait_until(lambda: "holding Claude Code replies" in log.read_text(), "failed inspection is logged")
            j.check(not (home / claude_open).exists() and not (home / claude_closed).exists(),
                    "a failed active-session check cannot resume a Claude conversation")
            claude_activity.write_text(json.dumps([{"pid": 123, "kind": "interactive", "sessionId": claude_open}]))
            delivered(claude_closed, claude_second.session, "Claude closed Chat")
            j.check(not (home / claude_open).exists(), "Claude's open conversation stays pending")
            claude_activity.write_text("[]")
            delivered(claude_open, claude_first.session, "Claude held Chat")
            text = "Claude declined after recording"
            reply = phone.ok("person-reply", "--item-id", claude_second.item, "--text", text)
            event = reply["response"]["entry"]["entry_id"]
            wait_until(lambda: f"Could not deliver Harklight update entry:{event}" in log.read_text(),
                       "a Claude turn that fails before its transcript can be read stays pending")
            transcript = home / "claude-settings" / "projects" / "fixture" / f"{claude_closed}.jsonl"
            transcript.parent.mkdir(parents=True)
            transcript.write_text((home / "last-claude-prompt.json").read_text())
            process.terminate()
            process.wait(timeout=10)
            process = start_service(log_file)
            handed_chat(phone, claude_second.item, text)
            j.equal((home / claude_closed).read_text().count(text), 1,
                    "a prompt present in the Claude transcript is acknowledged without another resume")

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

    name, shared, people, devices = start(j, "reply-service-groups")
    group = make_group(j, name, people, devices, j.unique("Reply service group"))
    status, invite = j.device_request(
        devices["alice"], "POST", f"/v2/groups/{group}/invitations",
        {"person_id": people["owner"]}, {"harklight-features": "shared_messages,groups"}, server=name,
    )
    j.equal(status, 200, "invite the sending connection's owner to the group")
    status, _ = j.device_request(
        devices["owner"], "POST", f"/v2/group-invitations/{invite['invitation']['id']}/accept",
        {}, {"harklight-features": "shared_messages,groups"}, server=name,
    )
    j.equal(status, 200, "the sending connection's owner joins the group")
    through, faulty = j.through_proxy(shared, server=name)
    grouped = enroll_as("grouped", through)
    group_thread = str(uuid4())
    grouped_sender = grouped.with_env(CODEX_THREAD_ID=group_thread)
    sent = j.send(grouped_sender, "--group-id", group, "--choice", "Yes", "--choice", "No")
    alice = devices["alice"]
    recipient_item = theirs(alice, sent.item, "--groups")
    alice.ok("person-reply", "--item-id", recipient_item, "--groups", "--text", "group Chat")
    with log.open("a") as log_file:
        process = start_service(log_file)
        try:
            delivered(group_thread, sent.session, "group Chat")
            faulty.set(DROP_REQUESTS)
            (home / "release-codex-queue").touch()
            group_scope = hashlib.sha256(device_id(shared).encode()).hexdigest()
            group_journal = base.parent / group_scope / "journal.sqlite3"

            def unsettled_receipt():
                with closing(sqlite3.connect(group_journal)) as db:
                    return db.execute("""SELECT h.op_id FROM wake_handoffs h
                        JOIN operations o ON h.op_id = o.op_id
                        WHERE o.state IN ('prepared', 'unknown')""").fetchone()

            wait_until(unsettled_receipt, "queue acceptance is durable while the receipt is unresolved")
            process.terminate()
            process.wait(timeout=10)
            faulty.set(PASS)
            process = start_service(log_file)
            handed_chat(alice, recipient_item, "group Chat", "--groups")
            alice.ok("answer", "--item-id", recipient_item, "--groups",
                     "--request-revision", "1", "--choice", "choice-1", "--comment", "group answer")
            delivered(group_thread, sent.session, "group answer")
            def group_answer_handed():
                message = grouped.ok("message-get", "--item-id", sent.item, "--groups")["message"]
                terminal = message["terminal"]
                return (terminal["speaker"]["id"] == people["alice"]
                        and terminal["delivery"].get("outcome") == "handed")

            wait_until(group_answer_handed, "the group answer has a handoff receipt")
            j.equal((home / group_thread).read_text().count("group Chat"), 1,
                    "retrying the receipt after restart never queues the Chat twice")
        finally:
            (home / "release-codex-queue").touch()
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=10)
            j.log(log.read_text())
            j.equal(grouped.run("service", "uninstall").code, 0, "uninstall the service")

    previous = os.environ.get("HARKLIGHT_E2E_PREVIOUS_SERVER_PACKAGE")
    if previous:
        older_server = j.extra_server("older-reply-service", package=previous)
        enrolled = j.agent(server=older_server)
        status, reply = j.device_request(enrolled, "GET", "/v2/agent/changes?after=0",
                                         headers={"Harklight-Ack2": "observe"}, server=older_server)
        if status == 400 and reply.get("field") == "harklight_ack2":
            older = enroll_as("older", enrolled).with_env(CODEX_THREAD_ID=str(uuid4()))
            try:
                result = older.run("setup")
                j.check("too old for automatic replies" in result.err and "Upgrade the Server" in result.err
                        and "Harklight reply service started." not in result.out,
                        "setup reports an older Server and tells the person to upgrade")
            finally:
                j.equal(older.run("service", "uninstall").code, 0, "remove the older Server's service")


JOURNEYS = [Journey("AG-16 Agent reply service", ["feed"], run)]
