"""AG-16 Agent setup, automatic reply routing, and connection cleanup."""
from contextlib import closing, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import fcntl
import http.client
import hashlib
import json
import os
import pty
import shlex
from pathlib import Path
import shutil
import socket
import sqlite3
import struct
import subprocess
import sys
import termios
from threading import Event, Thread
import time
from uuid import uuid4

from harness import Sent, json_lines, wait_until
from proxy import DROP_REQUESTS, PASS

from . import DoesNotApply, Journey
from .ag05_chat import legacy_session_end
from .ag06_feed import lose_response
from .ag09_shared_groups import make_group, start, theirs
from .ag12_owners import availability, device_id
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
    # A Server that accepts the reply service's session declaration says so in discovery;
    # against an older Server the service must keep today's behaviour.
    features = main.ok("capabilities").get("features") or {}
    declares_listening = features.get("reply_session_listening") is True
    other = j.agent("other")
    claude_identity = j.agent("claude")
    first_identity = j.agent("first")
    pi_identity = j.agent("pi-account")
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
    pi = os.environ.get("HARKLIGHT_E2E_PI")
    path = [str(bin_dir), *([str(Path(pi).parent)] if pi else []), env["PATH"]]
    env.update(PATH=os.pathsep.join(path), XDG_CONFIG_HOME=str(config), PI_OFFLINE="1")
    agent = j.client(name="service-client", env={**env, "CODEX_THREAD_ID": "", "PI_SESSION_ID": ""})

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
    tightbeam_origin = "agent:fixture:main s_origin"
    other_origin = "agent:fixture:main s_other"
    script("tightbeam", f'''#!/usr/bin/env python3
import json
import os
from pathlib import Path
import sys

if sys.argv[1:] == ["gateway-version"]:
    features = ["wake-successor-v1"] if (Path.home() / "keyed-wake").exists() else []
    print(json.dumps({{"features": features}}))
    sys.exit(0)
if sys.argv[1] == "wake":
    operation, option, session, stdin, key_option, key, caller, process = sys.argv[1:]
    assert (option, stdin, key_option, caller, process) == (
        "--session", "--prompt-stdin", "--key", "--as-process", "harklight-agent"
    )
    prompt = sys.stdin.read().strip()
    if prompt.startswith("A Harklight update is ready."):
        with (Path.home() / "tightbeam-references").open("a") as file:
            print(json.dumps([session, key, os.environ.get("TIGHTBEAM_BASE_DIR"), prompt]), file=file)
        print(json.dumps({{"wakeId": "w_reference"}}))
        sys.exit(0)
    _, payload = prompt.split("\\n", 1)
    update = json.loads(payload)
    allowed = (Path.home() / "allow-keyed-wake").exists()
    with (Path.home() / "tightbeam-wakes").open("a") as file:
        print(json.dumps([session, key, os.environ.get("TIGHTBEAM_BASE_DIR"), update]), file=file)
    if update["update"]["data"].get("text") == "retired target Chat":
        print(json.dumps({{"error": {{"code": "session_retired"}}}}), file=sys.stderr)
        sys.exit(1)
    if not allowed:
        print("temporary failure", file=sys.stderr)
        sys.exit(1)
    print(json.dumps({{"wakeId": "w_fixture"}}))
    sys.exit(0)

operation, option, session = sys.argv[1:]
assert (operation, option) == ("harklight-capture", "--session")
update = json.load(sys.stdin)
captures = Path.home() / "tightbeam-captures"
captures.mkdir(exist_ok=True)
(captures / (update["itemId"] + ".base")).write_text(os.environ.get("TIGHTBEAM_BASE_DIR", ""))
failed = session == "{tightbeam_origin}" and not (Path.home() / "allow-capture").exists()
with (captures / update["itemId"]).open("a") as file:
    print(json.dumps([session, update, not failed]), file=file)
sys.exit(int(failed))
''')
    j.stands_in.extend(["systemd and logind", "Codex CLI", "Tightbeam CLI"])

    def enroll_as(name, enrolled):
        data_dir = home / ".local/share/harklight-agent"
        identity = (data_dir if name == "default" else data_dir / "accounts" / name) / "identity"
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

    def handed_chat(person, item, text, *flags):
        def handed():
            entries = person.ok("item-get", "--item-id", item, "--entries", *flags)["entries"]["entries"]
            return any(entry.get("text") == text and entry["delivery"].get("outcome") == "handed"
                       and entry["delivery"]["delivered"] for entry in entries)

        wait_until(handed, f"{text} has a precise handoff receipt")

    def start_service(log_file):
        return subprocess.Popen([agent.binary, "service", "run"], env=agent.environ(),
                                stdin=subprocess.DEVNULL, stdout=log_file, stderr=log_file)

    def journal_for(connection):
        identity_scope = hashlib.sha256(device_id(connection).encode()).hexdigest()
        return base.parent / identity_scope / "journal.sqlite3"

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
    if pi:
        extension = home / ".pi/agent/extensions/harklight-replies.js"
        extension.write_text("// Installed by Harklight Agent setup.\n// previous extension\n")
    codex.ok("journal-id")
    if pi:
        j.check("previous extension" not in extension.read_text(),
                "the first command after upgrading refreshes the installed Pi extension")
    j.check((base / "connections" / "codex").is_file(),
            "the first command after upgrading an enrolled account installs the service")
    secondary = enroll_as("local", other)
    claude = enroll_as("claude-code", claude_identity)
    first_account = enroll_as("default", first_identity)
    pi_account = enroll_as("pi", pi_identity)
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
    nested_codex = second_sender.with_env(CLAUDE_CODE_SESSION_ID=str(uuid4()), CLAUDECODE="1")
    nested_claude = claude.with_env(CODEX_THREAD_ID=second_thread,
                                   CLAUDE_CODE_SESSION_ID=str(uuid4()))
    first = j.send(first_sender, "--reply", sender=sender)
    second = j.send(nested_codex, "--account", "codex", "--reply", sender=sender)
    third = j.send(third_sender, "--reply", sender=sender)
    claude_unrouted = j.send(nested_claude, "--account", "claude-code", "--reply", sender=sender)
    unrouted = j.send(codex, "--reply", sender=sender)
    tightbeam = first_account.with_env(TIGHTBEAM_HARKLIGHT_SESSION=tightbeam_origin,
                                       CODEX_THREAD_ID=third_thread)
    tightbeam_other = secondary.with_env(TIGHTBEAM_HARKLIGHT_SESSION=other_origin)
    tightbeam_pi = pi_account.with_env(TIGHTBEAM_HARKLIGHT_SESSION=other_origin,
                                        PI_SESSION_ID=str(uuid4()),
                                        PI_SESSION_FILE=str(home / "tightbeam-pi.jsonl"))
    routed_chat = j.send(tightbeam, "--reply", sender=sender)
    routed_answer = j.send(tightbeam_other, "--account", "local", "--choice", "Proceed",
                           "--choice", "Defer", sender=sender)

    def capture(sent, accepted):
        path = home / "tightbeam-captures" / sent.item

        def captured():
            if not path.exists():
                return False
            return next(((session, update) for session, update, success in
                         json_lines(path.read_text()) if success == accepted), None)

        return wait_until(captured, f"Tightbeam capture for {sent.title}")

    def check_envelope(actual, origin, sent, connection, account, revision):
        session, envelope = actual
        j.equal(session, origin, "the capture targets the exact originating Tightbeam session")
        expected = {"version": 1, "connectionId": device_id(connection), "account": account,
                    "sessionHandle": sent.session, "opId": sent.op, "senderId": sender,
                    "itemId": sent.item, "requestRevision": revision}
        j.equal({key: envelope[key] for key in expected}, expected,
                "the handoff carries the original send binding and the observed revision")
        j.check(isinstance(envelope["feedPosition"], str) and envelope["feedPosition"].isdigit()
                and bool(envelope["eventId"]), "the event identity and cursor are opaque strings")
        return envelope

    with log.open("a") as log_file:
        process = start_service(log_file)
        try:
            process = exercise_routed_listening(
                j, phone, sender, log, declares_listening, codex, second, third, unrouted,
                first_sender, delivered, handed_chat, process, lambda: start_service(log_file),
                journal_for(main))
            channel_thread = str(uuid4())
            channel = claude.with_env(CLAUDE_CODE_SESSION_ID=channel_thread)
            directory = Path(f"/tmp/harklight-claude-{channel_thread}")
            directory.mkdir(mode=0o700)
            try:
                address = directory / "channel.sock"

                @contextmanager
                def channel_receiver():
                    try:
                        with socket.socket(socket.AF_UNIX) as listener:
                            listener.bind(str(address))
                            listener.listen()
                            listener.settimeout(8)
                            yield listener
                    finally:
                        address.unlink(missing_ok=True)

                with channel_receiver():
                    routed = j.send(channel, "--reply", sender=sender)
                    answered = j.send(channel, "--reply", sender=sender, session=routed.session)
                    after_end = j.send(channel, "--reply", sender=sender, session=routed.session)

                process.terminate()
                process.wait(timeout=10)
                phone.ok("person-reply", "--item-id", routed.item, "--text", "Claude Channel closed Chat")
                phone.ok("answer", "--item-id", answered.item, "--request-revision", "1",
                         "--comment", "Claude Channel closed answer")
                process = start_service(log_file)
                claude_journal = journal_for(claude_identity)

                def pending_channel():
                    with closing(sqlite3.connect(claude_journal)) as db:
                        return db.execute(
                            "SELECT COUNT(*) FROM wake_updates WHERE item IN (?, ?)",
                            (routed.item, answered.item),
                        ).fetchone()[0] == 2

                def channel_bindings():
                    with closing(sqlite3.connect(claude_journal)) as db:
                        route = db.execute("SELECT target FROM wake_routes WHERE session = ?",
                                           (routed.session,)).fetchall()
                        items = db.execute("SELECT item, op_id FROM wake_items WHERE session = ? ORDER BY item",
                                           (routed.session,)).fetchall()
                    return route, items

                wait_until(pending_channel, "Chat and answer are queued while the Channel is closed after restart")
                bindings = channel_bindings()
                j.check(len(bindings[0]) == 1 and {item for item, _ in bindings[1]} ==
                        {routed.item, answered.item, after_end.item}, "the Channel has its original wake bindings")
                ended = legacy_session_end(j, claude, routed.session)
                j.equal(channel_bindings(), bindings, "legacy session end preserves the original wake bindings")
                j.check(pending_channel(), "legacy session end preserves the queued Channel updates")
                if ended.code != 0:
                    phone.ok("person-reply", "--item-id", after_end.item,
                             "--text", "Claude Channel Chat after legacy session end")

                with channel_receiver() as listener:
                    updates = {}
                    for _ in range(3 if ended.code != 0 else 2):
                        connection, _ = listener.accept()
                        with connection, connection.makefile() as stream:
                            envelope = json.loads(stream.readline())
                        j.equal(envelope["session"], routed.session, "Channel carries the original Harklight handle")
                        j.check(envelope["id"].startswith(f"{device_id(claude_identity)}/"),
                                "Channel event identity is scoped to the connection")
                        updates[envelope["update"]["data"]["item_id"]] = envelope["update"]

                j.equal(updates[routed.item]["data"]["text"], "Claude Channel closed Chat",
                        "returning Channel receives Chat from while it was closed")
                j.check("Claude Channel closed answer" in json.dumps(updates[answered.item]),
                        "returning Channel receives the answer from while it was closed")
                if ended.code != 0:
                    j.equal(updates[after_end.item]["data"]["text"], "Claude Channel Chat after legacy session end",
                            "a new reply after legacy session end still wakes the returning Channel")
                entries = phone.ok("item-get", "--item-id", routed.item, "--entries")["entries"]["entries"]
                reply = next(entry for entry in entries if entry.get("text") == "Claude Channel closed Chat")
                j.equal(reply["delivery"]["delivered"], False,
                        "a Channel offer does not mark the reply as picked up")
                with channel_receiver() as listener:
                    j.equal(next_offer(listener, 5)[1], None,
                            "an earlier plugin is offered each reply once, not again when it reopens")
            finally:
                shutil.rmtree(directory)
            exercise_confirmed_channel(j, claude, phone, sender, log, journal_for(claude_identity))
            phone.ok("answer", "--item-id", first.item, "--request-revision", "1", "--comment", "first answer")
            delivered(broken, first.session, "first answer")
            wait_until(lambda: "Could not deliver Harklight update" in log.read_text(), "failed queue is logged")

            phone.ok("person-reply", "--item-id", unrouted.item, "--text", "unrouted Chat")
            phone.ok("person-reply", "--item-id", claude_unrouted.item, "--text", "Claude Chat")
            phone.ok("person-reply", "--item-id", second.item, "--text", "nested Codex Chat")
            phone.ok("person-reply", "--item-id", third.item, "--text", "third Chat")
            delivered(second_thread, second.session, "nested Codex Chat")
            delivered(third_thread, third.session, "third Chat")
            handed_chat(phone, second.item, "nested Codex Chat")
            handed_chat(phone, third.item, "third Chat")
            j.equal(j.item(phone, unrouted.item)["availability"]["state"], "not_listening",
                    "the observation stream does not mark an unrouted conversation as listening")

            entries = phone.ok("item-get", "--item-id", unrouted.item, "--entries")["entries"]["entries"]
            entry = next(entry for entry in entries if entry.get("text") == "unrouted Chat")
            j.equal(entry["delivery"]["delivered"], False, "unrouted Chat remains available to its owner")

            catchup = codex.run("read", "--session", unrouted.session, "--ack2")
            j.equal(catchup.code, 0, "a session-scoped harness reader can run alongside the service")
            j.check("unrouted Chat" in catchup.out and "nested Codex Chat" not in catchup.out,
                    "catch-up sees its session without taking the Codex conversation's Chat")
            waiter = codex.stream("listen", "--follow", "--session", unrouted.session, "--ack2")
            try:
                phone.ok("person-reply", "--item-id", second.item, "--text", "still routed to Codex")
                phone.ok("person-reply", "--item-id", unrouted.item, "--text", "waiter follow-up")
                waiter.event(lambda update: update.get("data", {}).get("text") == "waiter follow-up",
                             "a live reply in the waiter's session")
                j.check(not any("still routed to Codex" in row for row in waiter.seen),
                        "the existing listener only receives its Harklight session")
                delivered(second_thread, second.session, "still routed to Codex")
            finally:
                waiter.stop()

            journal = journal_for(main)
            if pi:
                pi_scope = hashlib.sha256(device_id(other).encode()).hexdigest()
                pi_journal = base.parent / pi_scope / "journal.sqlite3"

                def stop_service():
                    process.terminate()
                    process.wait(timeout=10)

                def resume_service():
                    nonlocal process
                    process = start_service(log_file)

                exercise_pi(j, third_sender, phone, pi, sender, pi_journal, handed_chat,
                            stop_service, resume_service)

            phone.ok("person-reply", "--item-id", routed_chat.item, "--text", "Tightbeam Chat")
            rejected = capture(routed_chat, False)
            chat = check_envelope(rejected, tightbeam_origin, routed_chat, first_identity, None, 1)
            j.equal((chat["entry"]["author"], chat["entry"]["text"]), ("person", "Tightbeam Chat"),
                    "the capture carries the typed Chat")
            j.check("terminal" not in chat and "notice" not in chat["entry"],
                    "Chat contains only the Server's entry object")
            entries = phone.ok("item-get", "--item-id", routed_chat.item, "--entries")["entries"]["entries"]
            entry = next(entry for entry in entries if entry.get("text") == "Tightbeam Chat")
            j.check(entry["delivery"].get("outcome") != "handed", "a rejected capture does not mark Chat handed")
            secondary.ok("revise", "--item-id", routed_answer.item, "--base-revision", "1",
                         "--title", "Revise the request")
            phone.ok("answer", "--item-id", routed_answer.item, "--request-revision", "2",
                     "--choice", "choice-1", "--comment", "with a note")
            answer = check_envelope(capture(routed_answer, True), other_origin,
                                    routed_answer, other, "local", 2)
            j.equal(answer["terminal"]["outcome"].get("note"), "with a note",
                    "a failed route leaves the other connection free to capture a choice with its note")
            j.check("entry" not in answer, "the answer capture contains the typed terminal only")

            def answer_handed():
                message = secondary.ok("message-get", "--item-id", routed_answer.item)["message"]
                return message["terminal"]["delivery"].get("outcome") == "handed"

            wait_until(answer_handed, "a captured answer has a handoff receipt")
            j.check("result" not in secondary.ok("message-get", "--item-id", routed_answer.item)["message"],
                    "a handoff receipt does not report the person's answer received or applied")

            process.terminate()
            process.wait(timeout=10)
            (home / "allow-capture").touch()
            process = start_service(log_file)
            j.equal(capture(routed_chat, True), rejected, "restart retries the identical capture")
            handed_chat(phone, routed_chat.item, "Tightbeam Chat")

            lifecycle = j.send(tightbeam_other, "--reply", sender=sender)
            secondary.ok("retract", "--item-id", lifecycle.item)
            terminal = check_envelope(capture(lifecycle, True), other_origin,
                                      lifecycle, other, "local", 1)
            j.equal(terminal["terminal"]["state"], "retracted", "the typed lifecycle outcome reaches Tightbeam")

            fyi = j.send(tightbeam, "--account", "codex", kind="fyi", sender=sender)
            phone.ok("acknowledge", "--item-id", fyi.item)
            acknowledged = check_envelope(capture(fyi, True), tightbeam_origin, fyi, main, "codex", 1)
            j.check(acknowledged["terminal"]["acknowledged"] is True and "entry" not in acknowledged,
                    "the person's Acknowledge reaches Tightbeam with its original item payload")

            pi_chat = j.send(tightbeam_pi, "--account", "pi", "--reply", sender=sender)
            phone.ok("person-reply", "--item-id", pi_chat.item, "--text", "Tightbeam through Pi")
            pi_update = check_envelope(capture(pi_chat, True), other_origin,
                                       pi_chat, pi_identity, "pi", 1)
            j.equal(pi_update["entry"]["text"], "Tightbeam through Pi",
                    "an explicit Pi account still captures through Tightbeam")

            # Tightbeam sessions inherit their gateway's identity and state folders.
            inherited = {key: value for key, value in first_identity.env.items()
                         if key.startswith("HARKLIGHT_")}
            gateway_state = Path(inherited["HARKLIGHT_AGENT_STATE_DIR"])
            other_state = home / "other-state"
            in_gateway = agent.with_env(**inherited, CODEX_THREAD_ID=third_thread)
            other_base = str(home / "other tightbeam")
            in_session = in_gateway.with_env(TIGHTBEAM_HARKLIGHT_SESSION=other_origin,
                                             TIGHTBEAM_HOME=other_base)
            named = j.send(in_session, "--account", "local", "--reply", sender=sender)
            phone.ok("person-reply", "--item-id", named.item, "--text", "named account Chat")
            named_update = check_envelope(capture(named, True), other_origin, named, other, "local", 1)
            j.equal(named_update["entry"]["text"], "named account Chat",
                    "a named account's Chat reaches the Tightbeam session that inherited another identity")

            def base_used(sent):
                return (home / "tightbeam-captures" / f"{sent.item}.base").read_text()

            j.equal(base_used(named), other_base, "the reply goes to the sending session's own Tightbeam")
            j.equal(base_used(routed_answer), "", "a session that names no base folder keeps the default")

            def wake_target(sent, state, connection):
                scope = hashlib.sha256(device_id(connection).encode()).hexdigest()
                with closing(sqlite3.connect(state / scope / "journal.sqlite3")) as db:
                    (payload,) = db.execute("SELECT payload FROM operations WHERE op_id = ?", (sent.op,)).fetchone()
                return json.loads(payload)["prepared_send"].get("wake_target")

            for client, flags, state, connection, what in (
                    (in_gateway, ["--account", "local"], base.parent, other,
                     "a named account without a Tightbeam session"),
                    (in_session, [], gateway_state, first_identity, "the inherited connection"),
                    (in_session, ["--account", "default"], gateway_state, first_identity,
                     "the inherited connection named as default"),
                    (in_session.with_env(HARKLIGHT_ACCOUNT="local"), [], gateway_state, first_identity,
                     "an account named only in the environment"),
                    (in_session, ["--account", "local", "--state-dir", str(other_state)], other_state, other,
                     "a named account with its own state folder")):
                sent = j.send(client, *flags, "--reply", sender=sender)
                j.equal(wake_target(sent, state, connection), None, f"{what} records no reply route")

            (home / "keyed-wake").touch()
            legacy = j.send(in_session, "--account", "local", "--reply", sender=sender,
                            session=named.session)
            phone.ok("person-reply", "--item-id", legacy.item, "--text", "legacy route stays pinned")
            capture(legacy, True)

            keyed = j.send(in_session, "--account", "local", "--reply", sender=sender)
            j.equal(wake_target(keyed, base.parent, other)["executable"], str(bin_dir / "tightbeam"),
                    "the send saves the executable from its PATH")
            phone.ok("person-reply", "--item-id", keyed.item, "--text", "keyed wake Chat")
            wake_log = home / "tightbeam-wakes"
            wait_until(wake_log.exists, "the first ordinary wake was attempted")
            wait_until(lambda: wake_log.stat().st_size > 0, "the first attempt was written")
            first_wake = json_lines(wake_log.read_text())[0]
            session_key, wake_key, used_base, payload = first_wake
            j.equal((session_key, used_base), (other_origin, other_base),
                    "the keyed wake uses the saved session and base directory")
            j.equal(json.loads(wake_key), [device_id(other), payload["event"]],
                    "the key pairs the connection and event IDs")
            j.equal(payload["update"]["data"]["text"], "keyed wake Chat", "the wake contains the Chat")
            (home / "keyed-wake").unlink()
            (home / "allow-keyed-wake").touch()
            handed_chat(phone, keyed.item, "keyed wake Chat")
            j.equal(json_lines(wake_log.read_text())[-1], first_wake,
                    "the service retries the identical wake after a transient failure")
            j.check(not (home / "tightbeam-captures" / keyed.item).exists(),
                    "a failed ordinary wake never falls back to capture")

            retired = j.send(in_session, "--account", "local", "--reply", sender=sender,
                             session=keyed.session)
            phone.ok("person-reply", "--item-id", retired.item, "--text", "retired target Chat")

            def recorded(item):
                with closing(sqlite3.connect(journal_for(other))) as db:
                    return db.execute(
                        "SELECT delivered FROM wake_updates WHERE item = ?", (item,)
                    ).fetchone() == (1,)

            wait_until(lambda: recorded(retired.item), "retirement settles without retry")
            entries = phone.ok("item-get", "--item-id", retired.item, "--entries")["entries"]["entries"]
            chat = next(entry for entry in entries if entry.get("text") == "retired target Chat")
            j.check(not chat["delivery"].get("delivered"), "retirement records no Server handoff")

            (home / "keyed-wake").touch()
            remote_round_trip(j, agent, phone, main, other, other_origin, other_base, sender)

            peer = j.send(in_session, "--account", "local", "--reply", sender=sender,
                          session=keyed.session)
            secondary.ok("lifecycle", "--item-id", peer.item, "--action", "cleared")
            wait_until(lambda: recorded(peer.item), "an independently cleared request wakes the asking session")
            peer_wake = next((update for _, _, _, update in json_lines(wake_log.read_text())
                              if update["update"]["data"]["item_id"] == peer.item), None)
            j.check(peer_wake is not None, "the peer closure was delivered through an ordinary wake")

            peer_retract = j.send(in_session, "--account", "local", "--reply", sender=sender,
                                  session=keyed.session)
            tightbeam.with_env(HARKLIGHT_ACCOUNT="local").ok("retract", "--item-id", peer_retract.item)
            wait_until(lambda: recorded(peer_retract.item), "a peer retraction settles")
            j.check(any(update["update"]["data"]["item_id"] == peer_retract.item
                        for _, _, _, update in json_lines(wake_log.read_text())),
                    "a peer sharing the same Harklight account wakes the asking session on retract")

            own_retract = j.send(in_session, "--account", "local", "--reply", sender=sender,
                                 session=keyed.session)
            in_session.ok("retract", "--account", "local", "--item-id", own_retract.item)
            wait_until(lambda: recorded(own_retract.item), "the asking session's own retraction settles")
            j.check(not any(update["update"]["data"]["item_id"] == own_retract.item
                            for _, _, _, update in json_lines(wake_log.read_text())),
                    "the asking session's own retraction creates no wake")

            own = j.send(in_session, "--account", "local", "--reply", sender=sender,
                         session=keyed.session)
            j.send(in_session, "--account", "local", "--reply", "--supersedes", own.item,
                   sender=sender, session=keyed.session)
            wait_until(lambda: recorded(own.item), "the asking session's own replacement settles")
            j.check(not any(update["update"]["data"]["item_id"] == own.item
                            for _, _, _, update in json_lines(wake_log.read_text())),
                    "the asking session's own replacement creates no wake")

            for value in ("", "relative-base"):
                (home / "keyed-wake").touch()
                selected = in_session.with_env(TIGHTBEAM_BASE_DIR=value)
                sent = j.send(selected, "--account", "local", "--reply", sender=sender)
                target = wake_target(sent, base.parent, other)
                j.equal(Path(target["home"]), Path.cwd() / value,
                        "explicit Tightbeam base takes precedence and is resolved before delivery")
            (home / "keyed-wake").unlink()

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
            entries = phone.ok("item-get", "--item-id", claude_unrouted.item, "--entries")["entries"]["entries"]
            entry = next(entry for entry in entries if entry.get("text") == "Claude Chat")
            j.equal(entry["delivery"]["delivered"], False,
                    "Claude Code's Chat remains available to its own listener even with an inherited Codex thread")
            j.fixture("owner", "revoke-device", "--device", device_id(claude_identity))
            wait_until(lambda: not (base / "connections/claude-code").exists(),
                       "revoked Claude Code connection leaves the shared service")

            replacement = j.send(second_sender, "--reply", sender=sender, session=first.session)
            phone.ok("person-reply", "--item-id", replacement.item, "--text", "replacement Chat")
            delivered(second_thread, first.session, "replacement Chat")
            legacy_session_end(j, codex, first.session)

            offline_request = j.send(second_sender, "--reply", sender=sender)
            process.terminate()
            process.wait(timeout=10)
            phone.ok("person-reply", "--item-id", second.item, "--text", "offline Chat")
            phone.ok("answer", "--item-id", offline_request.item, "--request-revision", "1",
                     "--comment", "offline answer")
            process = start_service(log_file)
            delivered(second_thread, second.session, "offline Chat")
            delivered(second_thread, offline_request.session, "offline answer")

            j.fixture("owner", "revoke-device", "--device", device_id(main))
            wait_until(lambda: not (base / "connections/codex").exists(), "revoked connection leaves the service")
            j.check(unit.is_file(), "one connection's revocation preserves the shared service")
            phone.ok("person-reply", "--item-id", third.item, "--text", "after first revocation")
            delivered(third_thread, third.session, "after first revocation")
            j.fixture("owner", "revoke-device", "--device", device_id(other))
            j.fixture("owner", "revoke-device", "--device", device_id(first_identity))
            j.fixture("owner", "revoke-device", "--device", device_id(pi_identity))
            wait_until(lambda: not unit.exists() and not base.exists(), "last revocation uninstalls the service")
            if pi:
                j.check(not (home / ".pi/agent/extensions/harklight-replies.js").exists(),
                        "last disconnect removes the Pi reply extension")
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
    shared_port = free_port()
    (home / "keyed-wake").touch()
    @contextmanager
    def group_replies():
        with log.open("a") as output:
            process = start_service(output)
            try:
                yield
            finally:
                process.terminate()
                process.wait(timeout=10)

    with group_replies(), expose(j, agent, shared_port, "--tightbeam-profile", f"team={home / 'group-gateway'}"):
        client = j.client(name="group-satellite", env={
            "HARKLIGHT_REMOTE": f"http://127.0.0.1:{shared_port}",
            "HARKLIGHT_ACCOUNT": "grouped",
            "HARKLIGHT_REMOTE_WAKE_PROFILE": "team",
            "TIGHTBEAM_HARKLIGHT_SESSION": other_origin,
        })
        discovered = client.ok("capabilities")
        j.equal(discovered["person_id"], people["owner"], "remote capabilities discovers the account person")
        j.check(discovered["server_id"], "remote capabilities identifies the Server")
        book = {"users": {"reviewer": people["alice"]}, "groups": {"reviewers": group}}
        grouped.ok("team", "project", "--set-json", json.dumps(book))
        refused_edit = client.refused("team", "project", "--set-json", json.dumps(book))
        j.check("unavailable" in refused_edit.text, "remote callers cannot edit the local address book")
        j.equal(client.ok("team", "project"), book,
                "an unenrolled client reads the daemon account's map")
        absent_book = client.with_env(HARKLIGHT_ACCOUNT="codex").run("team", "project")
        j.check(absent_book.code != 0, "another account cannot read this account's map")
        grouped.ok("team", "first", "--set-json", json.dumps(book))
        named = j.send(client, "--team", "first", "--to", "user:reviewer", "--reply")
        remote_group = j.send(client, "--team", "project", "--to", "group:reviewers", "--reply", "--choice", "Yes", "--choice", "No",
                              session=named.session)
        revised = client.ok("revise", "--item-id", remote_group.item, "--groups",
                            "--base-revision", "1", "--title", j.unique("Mapped remote revision"))
        j.equal(revised["kind"], "committed", "the remote mapped message can be revised")
        lookup = client.ok("message-get", "--item-id", remote_group.item, "--shared", "--groups")
        j.check(remote_group.item in json.dumps(lookup), "remote lookup finds the mapped send")
        flags = ("--session", remote_group.session, "--groups", "--team", "project", "--pending")
        place = client.ok("read", *flags, "--prepare")
        remote_group_item = theirs(devices["alice"], remote_group.item, "--groups")
        devices["alice"].ok("person-reply", "--item-id", remote_group_item, "--groups",
                            "--text", "Chat in a group through the shared Agent")
        references = home / "tightbeam-references"
        def reference_for_group():
            if not references.exists():
                return None
            for _, _, _, prompt in json_lines(references.read_text()):
                if remote_group.session in prompt and '"team":"project"' in prompt.replace(" ", ""):
                    return json.loads(prompt.split("reference: ", 1)[1])
        wait_until(lambda: reference_for_group(), "the mapped group emits a scoped reference")
        reference = reference_for_group()
        j.equal((reference["team"], reference["scope"]), ("project", "groups"),
                "a reused session wakes with the originating item's team and group scope")
        resumed = client.lines("read", *flags, "--resume", place["token"])
        changes = client.lines("read", "--session", remote_group.session, "--groups", "--team", "project", "--ack2",
                               "--after", str(place["rev"]), "--continuation", place["continuation"])
        j.equal(resumed[-1]["kind"], "baseline_complete", "remote reads can resume a shared baseline")
        j.check("Chat in a group through the shared Agent" in json.dumps(resumed + changes),
                "the shared Agent returns group Chat through the caller's feed")
        attributed = [line["data"] for line in resumed + changes
                      if line.get("data", {}).get("text") == "Chat in a group through the shared Agent"]
        j.check(attributed and all(data.get("caller_user") == "reviewer" for data in attributed),
                "remote group Chat is attributed through the selected map")
        # Observe fresh turns without a service route or an ack2 reader serving them first.
        observer = client.without_env("TIGHTBEAM_HARKLIGHT_SESSION", "HARKLIGHT_REMOTE_WAKE_PROFILE")
        for audience, scope in (("user:reviewer", "--shared"), ("group:reviewers", "--groups")):
            fresh = j.send(observer, "--team", "project", "--to", audience,
                           "--choice", "Yes", "--choice", "No")
            own = theirs(devices["alice"], fresh.item, *(["--groups"] if scope == "--groups" else []))
            devices["alice"].ok("person-reply", "--item-id", own, scope, "--text", "Observed remote Chat")
            devices["alice"].ok("answer", "--item-id", own, scope,
                                "--request-revision", "1", "--choice", "choice-1")
            observed_flags = ("--session", fresh.session, scope, "--team", "project", "--pending")
            prepared = observer.ok("read", *observed_flags, "--prepare")
            observed = observer.lines("read", *observed_flags, "--resume", prepared["token"])
            entries = [line["data"] for line in observed
                       if line.get("data", {}).get("text") == "Observed remote Chat"]
            answers = [line["data"]["terminal"] for line in observed
                       if line.get("data", {}).get("terminal", {}).get("answer_id")]
            j.check(entries and answers, "remote observation returns both fresh Chat and answer")
            j.check(not entries[0].get("delivery", {}).get("delivered"),
                    "observation leaves the Chat unserved before the receipt")
            for identifier, value in (("--entry-id", entries[0]["entry_id"]),
                                      ("--answer-id", answers[0]["answer_id"])):
                receipt = observer.ok("receipt", "--item-id", fresh.item, scope, identifier, value)
                j.equal(receipt["kind"], "committed",
                        f"remote {scope} {identifier} receipt commits after observation")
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
        else:
            exercise_server_change_under_service(
                j, older_server, previous, enroll_as("upgrading", enrolled), log,
                start_service, delivered, handed_chat)


def exercise_server_change_under_service(j, name, previous, connection, log, start_service,
                                         delivered, handed_chat):
    """Server upgrades and rollbacks under a running reply service take effect without a restart.

    `name` is a Server running the previous release, which offers observation but not the
    listening declaration; it is upgraded to the Server under test and rolled back again.
    """
    features = connection.ok("capabilities").get("features") or {}
    if features.get("reply_session_listening") is True:
        j.log("the previous Server already advertises reply_session_listening; "
              "the upgrade-under-service section does not apply")
        j.equal(connection.run("service", "uninstall").code, 0, "remove the previous Server's service")
        return
    phone, sender = j.device(server=name), j.sender("server-change")
    thread = str(uuid4())
    routed = j.send(connection.with_env(CODEX_THREAD_ID=thread), "--reply", sender=sender)
    with log.open("a") as log_file:
        process = start_service(log_file)
        try:
            phone.ok("person-reply", "--item-id", routed.item, "--text", "before upgrade Chat")
            delivered(thread, routed.session, "before upgrade Chat")
            j.check(availability(phone, routed) != "listening",
                    "before the upgrade the routed conversation is not listening")

            # (a) The Server gains the listening declaration while the service keeps running.
            j.fixture("upgrade", "--server-package", j.server()["package_dir"], server=name)
            upgraded = connection.ok("capabilities").get("features") or {}
            j.check(upgraded.get("reply_session_listening") is True,
                    "the upgraded Server advertises reply_session_listening")
            wait_until(lambda: availability(phone, routed) == "listening",
                       "the routed conversation shows listening after the Server upgrade",
                       deadline=120)
            j.check(process.poll() is None,
                    "the routed conversation becomes listening without restarting the reply service")
            phone.ok("person-reply", "--item-id", routed.item, "--text", "after upgrade Chat")
            delivered(thread, routed.session, "after upgrade Chat")
            handed_chat(phone, routed.item, "after upgrade Chat")

            # (b) The Server loses it again while the service keeps running.
            before_rollback = len(log.read_text())
            j.fixture("upgrade", "--server-package", previous, server=name)
            # A JSON baseline page keeps a reader recent for a minute after it was served.
            wait_until(lambda: availability(phone, routed) != "listening",
                       "the routed conversation stops listening after the rollback", deadline=120)
            phone.ok("person-reply", "--item-id", routed.item, "--text", "after rollback Chat")
            delivered(thread, routed.session, "after rollback Chat")
            j.check(process.poll() is None, "the reply service keeps running across the rollback")
            j.check(availability(phone, routed) != "listening",
                    "after the rollback the routed conversation is not listening")
            j.check("listening_sessions" not in log.read_text()[before_rollback:],
                    "after the rollback the service reports no declaration error")
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=10)
            j.equal(connection.run("service", "uninstall").code, 0, "remove the upgrading Server's service")


def exercise_routed_listening(j, phone, sender, log, declares, codex, second, third, unrouted,
                              stuck_sender, delivered, handed_chat, process, restart, journal):
    """The person sees a conversation the reply service can deliver as listening.

    Returns the running service process; this section stops and restarts it twice.
    """
    routed = (second, third)
    if declares:
        for sent in routed:
            wait_until(lambda: availability(phone, sent) == "listening",
                       f"the routed conversation {sent.title} shows listening")
        j.check(True, "conversations with a registered reply route show listening while the service runs")
    j.check(availability(phone, unrouted) == "not_listening",
            "a conversation with no reply route stays not listening beside the service")

    # A route registered while the service's feed is already streaming.
    late_thread = str(uuid4())
    late = j.send(codex.with_env(CODEX_THREAD_ID=late_thread), "--reply", sender=sender)
    if declares:
        wait_until(lambda: availability(phone, late) == "listening",
                   "a route added while the feed streams becomes listening")
        j.check(True, "a reply route added while the service's feed streams shows listening")
    phone.ok("person-reply", "--item-id", late.item, "--text", "late route Chat")
    delivered(late_thread, late.session, "late route Chat")
    handed_chat(phone, late.item, "late route Chat")

    # Listening is not delivery: a routed reply its harness has not taken stays pending.
    stuck = j.send(stuck_sender, "--reply", sender=sender)
    if declares:
        wait_until(lambda: availability(phone, stuck) == "listening",
                   "the conversation whose harness refuses the queue shows listening")
    phone.ok("person-reply", "--item-id", stuck.item, "--text", "not yet handed Chat")
    thread_file = Path(j.home) / stuck_sender.env["CODEX_THREAD_ID"]
    wait_until(lambda: thread_file.exists() and "not yet handed Chat" in thread_file.read_text(),
               "the service offered the Chat to the refusing harness")
    entries = phone.ok("item-get", "--item-id", stuck.item, "--entries")["entries"]["entries"]
    entry = next(entry for entry in entries if entry.get("text") == "not yet handed Chat")
    j.check(entry["delivery"]["delivered"] is False and entry["delivery"].get("outcome") != "handed",
            "a listening conversation's reply stays pending until a handoff")

    if not declares:
        for sent in (*routed, late):
            j.check(availability(phone, sent) != "listening",
                    "against an older Server a routed conversation keeps its earlier not-listening state")
        j.check("listening_sessions" not in log.read_text(),
                "against an older Server the service reports no error for its declaration")

    # A stopped reply service is genuinely unavailable.
    process.terminate()
    process.wait(timeout=10)
    for sent in (*routed, late):
        # A JSON baseline page keeps a reader recent for a minute after it was served.
        wait_until(lambda: availability(phone, sent) != "listening",
                   f"{sent.title} stops listening when the service stops", deadline=120)
    j.check(availability(phone, second) == "not_listening",
            "with the reply service stopped the routed conversation shows not listening")

    # An agent with routes in many conversations: 310 session IDs are over 11,000 bytes,
    # more than a request header may carry. The stand-in routes share the late route's target.
    with closing(sqlite3.connect(journal)) as db:
        (target,) = db.execute("SELECT target FROM wake_routes WHERE session = ?",
                               (late.session,)).fetchone()
        db.executemany("INSERT INTO wake_routes (session, target) VALUES (?, ?)",
                       [(str(uuid4()), target) for _ in range(310)])
        db.commit()
        routes = db.execute("SELECT COUNT(*) FROM wake_routes").fetchone()[0]
    j.check(routes > 300, "the connection has more than 300 registered reply routes")
    process = restart()
    if declares:
        for sent in (second, late):
            wait_until(lambda: availability(phone, sent) == "listening",
                       f"{sent.title} shows listening beside more than 300 routes")
        j.check(True, "with more than 300 routes the routed conversations show listening")
    phone.ok("person-reply", "--item-id", late.item, "--text", "many routes Chat")
    delivered(late_thread, late.session, "many routes Chat")
    handed_chat(phone, late.item, "many routes Chat")
    j.check(True, "with more than 300 routes the service still follows the feed and delivers")
    if not declares:
        j.check(availability(phone, late) != "listening",
                "against an older Server many routes keep the earlier not-listening state")
        j.check("listening_sessions" not in log.read_text(),
                "against an older Server many routes cause no declaration error")

    # Leave the rest of the journey with its original routes.
    process.terminate()
    process.wait(timeout=10)
    with closing(sqlite3.connect(journal)) as db:
        db.execute("DELETE FROM wake_routes WHERE target = ? AND session NOT IN "
                   "(SELECT session FROM wake_items)", (target,))
        db.commit()
    return restart()


def next_offer(listener, seconds):
    """The next offer on a Claude Code socket, as (connection, envelope), or (None, None)."""
    listener.settimeout(seconds)
    try:
        connection, _ = listener.accept()
    except TimeoutError:
        return None, None
    connection.settimeout(10)
    line = b""
    while not line.endswith(b"\n"):
        data = connection.recv(65536)
        if not data:
            break
        line += data
    return connection, json.loads(line)


def exercise_confirmed_channel(j, claude, phone, sender, log, journal):
    """Plugin 0.2.2 or later confirms each reply on confirmed.sock by writing back its ID
    once the reply has started a turn. Until then the Agent keeps the reply pending and
    offers it again, with the same ID, when the conversation next opens."""
    thread = str(uuid4())
    agent = claude.with_env(CLAUDE_CODE_SESSION_ID=thread)
    directory = Path(f"/tmp/harklight-claude-{thread}")
    directory.mkdir(mode=0o700)
    failures = "Could not deliver Harklight update"

    @contextmanager
    def conversation_open():
        # Like the real plugin: confirmed.sock is there for as long as channel.sock is.
        paths = [directory / "confirmed.sock", directory / "channel.sock"]
        try:
            with socket.socket(socket.AF_UNIX) as confirming, socket.socket(socket.AF_UNIX) as plain:
                for listener, path in zip((confirming, plain), paths):
                    listener.bind(str(path))
                    listener.listen()
                yield confirming, plain
        finally:
            for path in paths:
                path.unlink(missing_ok=True)

    def offered(event):
        with closing(sqlite3.connect(journal)) as db:
            return db.execute("SELECT COUNT(*) FROM wake_channel_offers WHERE event = ?",
                              (event,)).fetchone()[0] == 1

    def failed_after(count):
        wait_until(lambda: log.read_text().count(failures) > count,
                   "the Agent to record an unconfirmed offer as not delivered", deadline=30)

    try:
        with conversation_open() as (confirming, plain):
            sent = j.send(agent, "--reply", sender=sender)
            phone.ok("person-reply", "--item-id", sent.item, "--text", "Confirmed Chat")
            # Claude Code goes away before reading the offer, so the write can fail.
            before = log.read_text().count(failures)
            confirming.settimeout(30)
            connection, _ = confirming.accept()
            connection.close()
            failed_after(before)
            # The Agent tries again; this time Claude Code reads the offer and then goes away
            # before the reply starts a turn.
            before = log.read_text().count(failures)
            connection, envelope = next_offer(confirming, 30)
            j.check(connection is not None, "an offer that was not confirmed is made again")
            j.equal(envelope["update"]["data"]["text"], "Confirmed Chat", "the offer carries the Chat")
            j.equal(envelope["session"], sent.session, "the offer carries the original Harklight handle")
            first_id = envelope["id"]
            event = first_id.split("/", 1)[1]
            connection.close()
            failed_after(before)
            j.check(not offered(event), "an offer that was never confirmed leaves the reply pending")
            j.equal(next_offer(plain, 0.5)[1], None,
                    "a confirming plugin is not offered the reply on channel.sock as well")
        # The conversation stays closed past the Agent's retry, so the reply waits for it.
        time.sleep(17)
        j.check(not offered(event), "the reply stays pending while the conversation is closed")
        with conversation_open() as (confirming, plain):
            connection, envelope = next_offer(confirming, 30)
            j.check(connection is not None, "the pending reply is offered when the conversation opens")
            j.equal(envelope["id"], first_id, "the reply is offered again with the same ID")
            j.equal(envelope["update"]["data"]["text"], "Confirmed Chat",
                    "the returning conversation receives the Chat that was never confirmed")
            connection.sendall(f"{first_id}\n".encode())
            connection.close()
            wait_until(lambda: offered(event), "the Agent to record the confirmed offer")
            j.equal(next_offer(plain, 0.5)[1], None, "the confirmed reply was offered on one socket only")
        entries = phone.ok("item-get", "--item-id", sent.item, "--entries")["entries"]["entries"]
        reply = next(entry for entry in entries if entry.get("text") == "Confirmed Chat")
        j.equal(reply["delivery"]["delivered"], False,
                "a confirmed Channel offer does not mark the reply as picked up")
        with conversation_open() as (confirming, plain):
            phone.ok("person-reply", "--item-id", sent.item, "--text", "Chat after confirmation")
            # Replies go to a conversation in order, so a repeat of the confirmed reply would
            # arrive before this one.
            connection, envelope = next_offer(confirming, 30)
            j.check(connection is not None, "the reopened conversation is offered the next Chat")
            j.equal(envelope["update"]["data"]["text"], "Chat after confirmation",
                    "a confirmed reply is not offered again when the conversation reopens")
            connection.sendall(f"{envelope['id']}\n".encode())
            connection.close()
            j.equal(next_offer(confirming, 5)[1], None, "each confirmed reply is offered once")
            j.equal(next_offer(plain, 0.5)[1], None, "nothing is offered on channel.sock")
    finally:
        shutil.rmtree(directory)


def exercise_pi(j, agent, phone, pi, sender, journal, handed_chat, stop_service, resume_service):
    """A real Pi session uses a fixture model to issue a built-in shell call."""
    home = Path(j.home)
    profile = home / ".pi/agent"
    extension = profile / "extensions/harklight-replies.js"
    j.check(extension.is_file(), "setup installs the Pi reply extension")
    send_file = home / "pi-harklight-send.json"
    title = j.unique("Pi shell send")
    args = [agent.binary, "send", "--session", "new",
            "--sender-id", sender, "--type", "request", "--title", title, "--reply"]
    shell = f"{shlex.join(args)} > {shlex.quote(str(send_file))}"
    process_checks = home / "pi-process-checks"
    ps = home / "bin/ps"
    ps.write_text("#!/bin/sh\n"
                  f"if [ \"$*\" = '-x -o pid= -o stat= -o comm= -o args=' ]; then "
                  f"printf 'check\\n' >> {shlex.quote(str(process_checks))}; fi\n"
                  "exec /bin/ps \"$@\"\n")
    ps.chmod(0o700)

    def send_reply(item, text):
        reply = phone.ok("person-reply", "--item-id", item, "--text", text)
        return "entry:" + reply["response"]["entry"]["entry_id"]

    def delivery_state(event):
        with closing(sqlite3.connect(journal)) as db:
            return db.execute("SELECT delivered FROM wake_updates WHERE event = ?", (event,)).fetchone()

    def confirm_reply(item, text, event, deadline=60):
        wait_until(lambda: delivery_state(event) == (1,),
                   f"{text} is durably handed off by the reply service", deadline=deadline)
        handed_chat(phone, item, text)

    paused_model = Event()
    release_model = Event()

    class Model(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            messages = request["messages"]
            last = json.dumps(messages[-1].get("content"))
            if "interrupted Pi Chat" in last:
                paused_model.set()
                release_model.wait(timeout=20)
                return
            if "Send the Harklight fixture request" in last:
                delta = {"role": "assistant", "tool_calls": [{
                    "index": 0, "id": "call_send", "type": "function",
                    "function": {"name": "bash", "arguments": json.dumps({"command": shell})},
                }]}
                reason = "tool_calls"
            else:
                delta = {"role": "assistant", "content": "Fixture turn complete"}
                reason = "stop"
            chunks = [
                {"id": "fixture", "object": "chat.completion.chunk", "model": "fixture",
                 "choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
                {"id": "fixture", "object": "chat.completion.chunk", "model": "fixture",
                 "choices": [{"index": 0, "delta": {}, "finish_reason": reason}],
                 "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}},
            ]
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            for chunk in chunks:
                self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode())
            self.wfile.write(b"data: [DONE]\n\n")

    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as model:
        thread = Thread(target=model.serve_forever, daemon=True)
        thread.start()
        try:
            (profile / "models.json").write_text(json.dumps({"providers": {"fixture": {
                "baseUrl": f"http://127.0.0.1:{model.server_port}/v1",
                "api": "openai-completions", "apiKey": "local-fixture",
                "models": [{"id": "fixture"}],
            }}}))
            file = home / "pi-conversation.jsonl"
            argv = [pi, "--session", str(file), "--provider", "fixture", "--model", "fixture"]
            env = {**agent.environ(), "TERM": "xterm-256color"}

            def transcript():
                return [json.loads(line) for line in file.read_text().splitlines()] if file.exists() else []

            def accepted(text):
                return [row for row in transcript() if row.get("type") == "custom_message"
                        and row.get("customType") == "harklight"
                        and text in json.dumps(row["content"])]

            @contextmanager
            def terminal_pi(*args):
                master, terminal = pty.openpty()
                fcntl.ioctl(terminal, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 108, 0, 0))
                proc = subprocess.Popen([*argv, *args], cwd=home, env=env, stdin=terminal,
                                        stdout=terminal, stderr=terminal)
                os.close(terminal)

                def drain():
                    try:
                        while os.read(master, 8192):
                            pass
                    except OSError:
                        pass  # The terminal closes with Pi.

                terminal_reader = Thread(target=drain, daemon=True)
                terminal_reader.start()
                try:
                    yield proc
                finally:
                    if proc.poll() is None:
                        proc.terminate()
                    proc.wait(timeout=15)
                    terminal_reader.join(timeout=5)
                    os.close(master)

            with terminal_pi("Send the Harklight fixture request") as proc:
                wait_until(lambda: send_file.exists() and send_file.stat().st_size > 0,
                           "Pi's built-in shell sends a Harklight request")
                sent = json.loads(send_file.read_text())
                item = sent["item_id"]
                text = "open Pi Chat"
                confirm_reply(item, text, send_reply(item, text))
                j.equal(len(accepted(text)), 1, "the live Pi extension records the open reply in place")
                j.check(proc.poll() is None, "Pi is still open after accepting the reply")

                text = "interrupted Pi Chat"
                interrupted = send_reply(item, text)
                wait_until(lambda: paused_model.is_set() and accepted(text),
                           "Pi records the interrupted reply before the turn settles")
                j.equal(delivery_state(interrupted), (0,), "the interrupted reply is pending before the crash")
                proc.kill()

            release_model.set()
            confirm_reply(item, "interrupted Pi Chat", interrupted)
            j.equal(file.read_text().count("interrupted Pi Chat"), 1,
                    "the running service never injects the interrupted reply twice")

            with terminal_pi("--no-extensions", "Pi without Harklight extension") as proc:
                wait_until(lambda: file.exists() and "Pi without Harklight extension" in file.read_text(),
                           "the same conversation is open without the extension")
                checks_before = process_checks.stat().st_size if process_checks.exists() else 0
                base = journal.parent.parent / "reply-service"
                directory = Path("/tmp") / f"harklight-pi-{hashlib.sha256(os.fsencode(base)).hexdigest()[:24]}"
                address = directory / hashlib.sha256(os.fsencode(file)).hexdigest()[:20]
                address.unlink(missing_ok=True)
                text = "Pi Chat with a disappearing extension"
                with closing(socket.socket(socket.AF_UNIX)) as listener:
                    listener.bind(str(address))
                    listener.listen()
                    listener.settimeout(8)
                    held = send_reply(item, text)
                    connection, _ = listener.accept()
                    with connection, connection.makefile() as stream:
                        offered = json.loads(stream.readline())
                        j.equal(offered["update"]["data"]["text"], text,
                                "the extension disconnects after receiving the intended update")
                        address.unlink()
                        listener.close()
                wait_until(lambda: process_checks.exists() and process_checks.stat().st_size > checks_before,
                           "the service checks for a blocker after the extension disappears", deadline=8)
                j.equal(delivery_state(held), (0,), "the service keeps the reply pending while Pi is open")
                j.check(proc.poll() is None and text not in file.read_text(),
                        "an open Pi without the extension keeps its transcript free of concurrent writes")

            confirm_reply(item, text, held, deadline=8)
            j.check(text in file.read_text(),
                    "the service resumes the exact saved conversation after the terminal exits")

            backup = file.with_suffix(".pending")
            file.rename(backup)
            try:
                text = "Pi Chat with a missing session file"
                missing = send_reply(item, text)
                wait_until(lambda: delivery_state(missing) == (0,), "the service queues Chat for the missing file")
                # Give the worker time to observe the missing file before restoring it.
                time.sleep(2)
                j.check(not file.exists() and delivery_state(missing) == (0,),
                        "a missing saved file leaves the reply pending without creating a replacement")
            finally:
                backup.rename(file)
            confirm_reply(item, text, missing, deadline=8)
            j.check(text in file.read_text(), "restoring the saved file delivers the pending Chat promptly")

            stop_service()
            offline = send_reply(item, "Pi Chat while closed during service restart")
            phone.ok("answer", "--item-id", item, "--request-revision", "1",
                     "--comment", "Pi answer while closed during service restart")
            resume_service()
            confirm_reply(item, "Pi Chat while closed during service restart", offline)
            wait_until(lambda: "Pi answer while closed during service restart" in file.read_text(),
                       "the answer reaches the same saved Pi file after restart")
            j.check(True, "the service resumes the saved Pi conversation for the retained answer")
        finally:
            model.shutdown()
            thread.join()



def free_port():
    with closing(socket.socket()) as reserved:
        reserved.bind(("127.0.0.1", 0))
        return reserved.getsockname()[1]


@contextmanager
def expose(j, daemon, port, *flags):
    with Path(j.path("shared-agent.log")).open("a+") as log:
        process = subprocess.Popen([
            daemon.binary, "service", "expose", "--listen", f"127.0.0.1:{port}", *flags,
        ], env=daemon.environ(), stdout=log, stderr=log)
        try:
            def listening():
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=1):
                        return True
                except OSError:
                    return False
            wait_until(listening, "the shared Agent is reachable")
            yield
        finally:
            process.terminate()
            process.wait(timeout=10)


def remote_round_trip(j, daemon, phone, local_connection, connection, session, gateway_base, sender):
    first_home = Path(j.path("satellite-one"))
    second_home = Path(j.path("satellite-two"))
    first_home.mkdir()
    second_home.mkdir()

    def satellite(home, origin):
        return j.client(name=home.name, env={
            "HOME": str(home),
            "XDG_DATA_HOME": str(home / "data"),
            "XDG_STATE_HOME": str(home / "state"),
            "HARKLIGHT_REMOTE": origin,
            "HARKLIGHT_ACCOUNT": "local",
            "HARKLIGHT_REMOTE_WAKE_PROFILE": "team",
            "TIGHTBEAM_HARKLIGHT_SESSION": session,
        })

    port = free_port()
    origin = f"http://127.0.0.1:{port}"
    first = satellite(first_home, origin)
    second = satellite(second_home, origin)
    reply_text = j.unique("Reply fetched directly through Harklight")
    title = j.unique("Shared connection")

    class LoseResponse(BaseHTTPRequestHandler):
        def do_POST(self):
            payload = self.rfile.read(int(self.headers["Content-Length"]))
            with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=10)) as forward:
                forward.request("POST", self.path, payload, {"Content-Type": "application/json"})
                response = forward.getresponse()
                self.server.outcome = json.loads(response.read())
            self.close_connection = True

    @contextmanager
    def dropped_response():
        with ThreadingHTTPServer(("127.0.0.1", 0), LoseResponse) as proxy:
            worker = Thread(target=proxy.serve_forever, daemon=True)
            worker.start()
            try:
                yield proxy, f"http://127.0.0.1:{proxy.server_port}"
            finally:
                proxy.shutdown()
                worker.join(timeout=5)

    profile = ["--tightbeam-profile", f"team={gateway_base}"]
    with expose(j, daemon, port, *profile), dropped_response() as (proxy, dropped_url):
        lost = first.run("--remote", dropped_url, "send",
                         "--session", "new", "--type", "request", "--title", title,
                         "--sender-id", sender, "--reply", "--choice", "One", "--choice", "Two")
        j.equal(lost.code, 7, "a lost Agent response reports an uncertain write")
        op = lost.json["op_id"]
        committed = json_lines(proxy.outcome["stdout"])[-1]
        j.equal(committed["op_id"], op, "the client retains the daemon's exact write key")
    with expose(j, daemon, port, *profile):
        settled = second.ok("retry", "--op-id", op)
        j.equal(settled["item_id"], committed["item_id"],
                "another client settles the same remote send after restart")
        sent = Sent(settled, title)
        attached_bytes = bytes(range(256)) * 1000
        attachment = j.path("remote-attachment.bin", attached_bytes)
        phone.ok("person-reply", "--item-id", sent.item, "--text", reply_text, "--file", attachment)

        wakes = Path(j.home) / "tightbeam-references"
        wait_until(lambda: wakes.exists() and wakes.stat().st_size > 0,
                   "the Agent queues a generic Tightbeam wake")
        records = json_lines(wakes.read_text())
        j.equal(len(records), 1, "the remote Chat produces one generic wake")
        wake_session, wake_key, wake_base, prompt = records[0]
        j.equal((wake_session, wake_base), (session, gateway_base),
                "the shared Agent uses the satellite session and configured gateway")
        j.equal(json.loads(wake_key)[0], device_id(connection),
                "the wake retry key is scoped to the daemon's connection")
        j.check(sent.session in prompt and reply_text not in prompt,
                "Tightbeam receives a conversation reference without the Chat text")
        entries = phone.ok("item-get", "--item-id", sent.item, "--entries")["entries"]["entries"]
        chat = next(entry for entry in entries if entry.get("text") == reply_text)
        file_id = chat["files"][0]["file_id"]
        destination = second_home / "download.bin"
        saved = second.ok("file-get", "--file-id", file_id, "--output", str(destination))
        j.equal(destination.read_bytes(), attached_bytes, "remote downloads preserve binary bytes")
        j.equal(saved["path"], str(destination), "remote downloads report the caller's destination")
        missing = second_home / "missing.bin"
        second.refused("file-get", "--file-id", "no-such-file", "--output", str(missing))
        j.check(not missing.exists(), "a refused remote download creates no destination")
        report = ("file-use", "--item-id", sent.item, "--entry-id", chat["entry_id"],
                  "--file-id", file_id, "--transferred", "--used")
        j.equal(second.refused(*report).json["error"], "not_found",
                "a remote file report needs the Chat receipted first")
        j.check(not chat["delivery"].get("delivered"), "a reference alone is not a handoff")
        # The connected person's request is read and answered through the shared Agent.
        viewed = second.ok("item-get", "--item-id", sent.item, "--entries")
        j.equal((viewed["item"]["item"]["item_id"], viewed["item"]["message"]["title"]),
                (sent.item, title), "remote item-get reads the person's request")
        j.check(any(entry.get("text") == reply_text for entry in viewed["entries"]["entries"]),
                "remote item-get --entries shows the person's conversation")
        j.equal(viewed["item"].get("terminal"), None, "the request is still open")
        revised_title = title + " v2"
        second.ok("revise", "--item-id", sent.item, "--base-revision", "1", "--title", revised_title)
        j.equal(second.ok("item-get", "--item-id", sent.item)["item"]["message"]["title"], revised_title,
                "remote item-get reads the request's current revision")
        stale = first.refused("answer", "--item-id", sent.item, "--request-revision", "1",
                              "--choice", "choice-1", "--comment", "Answer to the old revision")
        j.equal(stale.json["error"], "stale_request",
                "a remote answer to a revision that has changed is refused")
        j.equal(j.item(phone, sent.item).get("terminal"), None,
                "the refused remote answer leaves the request open for the person")
        j.equal(second.ok("item-get", "--item-id", sent.item)["item"].get("terminal"), None,
                "and remote item-get still shows it open")
        first.ok("answer", "--item-id", sent.item, "--request-revision", "2",
                 "--choice", "choice-1", "--comment", "Answer after the first Chat")
        shown = j.item(phone, sent.item)["terminal"]["answer"]
        j.equal((shown["kind"], shown["id"], shown.get("note")),
                ("choice", "choice-1", "Answer after the first Chat"),
                "the person's own device shows the remote answer as the person's choice and note")
        heard = second.ok("message-get", "--item-id", sent.item)["message"]["terminal"]
        j.equal((heard["state"], heard["outcome"]["id"], heard["outcome"]["note"]),
                ("answered", "choice-1", "Answer after the first Chat"),
                "the sending conversation hears the remote answer as the person's answer")
        phone.ok("person-reply", "--item-id", sent.item, "--text", "Chat after the answer")

    with expose(j, daemon, port, *profile):
        with dropped_response() as (proxy, dropped_url):
            lost_read = first.run("--remote", dropped_url, "read", "--session", sent.session, "--ack2")
            j.check(lost_read.code != 0 and reply_text in proxy.outcome["stdout"],
                    "a connection drop can lose a reply after the daemon finished reading")
        expected = second.ok("journal-id")["journal_id"]
        absent = second.run("retry", "--op-id", str(uuid4()), "--journal-id", expected)
        j.equal(absent.json["kind"], "operation_absent",
                "a client can prove a missing operation in the intact journal")
        received = second.run("read", "--session", sent.session, "--ack2")
        j.check(received.code == 0 and all(text in received.out for text in (
                    reply_text, "Answer after the first Chat", "Chat after the answer")),
                "repeating a lost remote read returns the answer and both pending Chat entries")
        snapshot = second.run("read", "--session", sent.session, "--snapshot")
        j.check(snapshot.code == 0 and "Chat after the answer" in snapshot.out,
                "an explicit remote snapshot gives a fresh pending baseline")
        position = json_lines(received.out)[-1]["rev"]
        incremental_text = "Chat after the saved remote position"
        phone.ok("person-reply", "--item-id", sent.item, "--text", incremental_text)
        incremental = ("read", "--session", sent.session, "--after", str(position))
        with dropped_response() as (proxy, dropped_url):
            lost_incremental = first.run("--remote", dropped_url, *incremental)
            j.check(lost_incremental.code != 0 and incremental_text in proxy.outcome["stdout"],
                    "a dropped incremental read had fetched the new Chat")
        entries = phone.ok("item-get", "--item-id", sent.item, "--entries")["entries"]["entries"]
        pending = next(entry for entry in entries if entry.get("text") == incremental_text)
        j.check(not pending["delivery"].get("delivered"),
                "a dropped incremental read without --ack2 records no Server handoff")
        repeated = second.run(*incremental)
        j.check(repeated.code == 0 and incremental_text in repeated.out,
                "an incremental read can be repeated from the caller's saved position")
        second.ok("receipt", "--item-id", sent.item, "--entry-id", chat["entry_id"])
        used = second.ok(*report)
        j.equal(used["kind"], "committed", "remote file-use commits on the connection host")
        reported = [(u["transfer"], u["use"]) for u in used["response"]["entry"]["delivery"]["file_uses"]]
        j.equal(reported, [("transferred", "used")], "remote file-use returns the recorded use")
        seen = phone.ok("item-get", "--item-id", sent.item, "--entries")["entries"]["entries"]
        seen_uses = next(e for e in seen if e["entry_id"] == chat["entry_id"])["delivery"].get("file_uses", [])
        j.equal([(u["transfer"], u["use"]) for u in seen_uses], [("transferred", "used")],
                "the Server shows the person's file as transferred and used after a remote report")
        repeat = second.ok(*report)
        j.equal(repeat["response"].get("duplicate"), True, "repeating a remote file report is a duplicate")
        if second.ok("capabilities").get("features", {}).get("message_html") is True:
            page = '<style>b{color:red}</style><b>Remote Héllo ☃</b>\n<script>1 < 2 && "x"</script>\n'
            html_sent = j.send(second, "--html-file", j.path("remote-page.html", page.encode()),
                               kind="fyi", sender=sender)
            j.equal(second.ok("message-get", "--item-id", html_sent.item)["message"]["message"]["html"], page,
                    "a remote send --html-file stores the caller's file verbatim")
        from .ag13_progress_reminders import sent_message, send_progress
        progress = send_progress(j, second)
        progress_item, progress_session = progress["item_id"], progress["session_handle"]
        initial = sent_message(second, progress_item)
        with dropped_response() as (proxy, dropped_url):
            lost = first.run("--remote", dropped_url, "progress",
                             "--session", progress_session, "--request", progress_item,
                             "--percent", "60", "--stage", "verify")
            j.equal(lost.code, 7, "a lost remote Progress response reports an uncertain write")
            progress_op = lost.json["op_id"]
            committed = json_lines(proxy.outcome["stdout"])[-1]
            j.equal(committed["op_id"], progress_op,
                    "remote Progress automatically retains the exact operation key")
        settled_progress = second.ok("retry", "--op-id", progress_op)
        j.equal(settled_progress["kind"], "committed", "retry settles the remote Progress update")
        updated = sent_message(second, progress_item)
        j.equal(updated["revision"], initial["revision"] + 1,
                "the recovered Progress update creates exactly one new revision")
        report = updated["message"]["progress"]
        j.equal((report["percent"], report["stage"]), (60, "verify"),
                "remote readback shows the new percent and stage")
        j.equal(j.item(phone, progress_item)["message"]["progress"], report,
                "the person sees the remote Progress update")
        second.ok("retry", "--op-id", progress_op)
        j.equal(sent_message(second, progress_item)["revision"], updated["revision"],
                "repeating retry does not create another Progress revision")
        if second.ok("capabilities").get("features", {}).get("progress_plan") is True:
            plan = {"steps": ["Build", "Verify"], "current_step": "Verify"}
            second.ok("progress", "--session", progress_session, "--request", progress_item,
                      "--progress-plan-json", json.dumps(plan))
            planned = sent_message(second, progress_item)
            j.equal(planned["revision"], updated["revision"] + 1,
                    "a remote plan-only edit creates a new revision")
            current = planned["message"]["progress"]
            j.equal(current.get("plan"), plan, "remote readback shows the edited plan")
            for field in ("percent", "stage", "note", "segments"):
                j.equal(current.get(field), report.get(field),
                        f"the remote plan-only edit preserves {field}")
            j.equal(j.item(phone, progress_item)["message"]["progress"], current,
                    "the person sees the same plan-only revision")
        second.ok("reply", "--item-id", sent.item, "--in-reply-to", chat["entry_id"],
                  "--body", "Response from another machine")
        entries = phone.ok("item-get", "--item-id", sent.item, "--entries")["entries"]["entries"]
        j.check(any(entry.get("text") == "Response from another machine" for entry in entries),
                "the person sees the second client's answer in the original conversation")
        j.check(all(not (home / "data").exists() for home in (first_home, second_home)),
                "remote clients created no local Harklight identity")
        local = first.without_env("HARKLIGHT_ACCOUNT", "TIGHTBEAM_HARKLIGHT_SESSION").with_env(
            **{**local_connection.env, "HARKLIGHT_AGENT_STATE_DIR": str(first_home / "local-state")})
        own = j.send(local, "--local", sender=sender, kind="fyi")
        j.equal(j.item(phone, own.item)["message"]["title"], own.title,
                "the client can use its separate enrolled connection with --local")

JOURNEYS = [Journey("AG-16 Agent reply service", ["feed"], run)]
