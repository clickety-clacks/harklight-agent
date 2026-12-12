"""AG-16 Agent setup, automatic Codex routing, and connection cleanup."""
from contextlib import closing, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import fcntl
import hashlib
import json
import os
import pty
import shlex
from pathlib import Path
import shutil
import sqlite3
import struct
import subprocess
import sys
import termios
from threading import Event, Thread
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
    claude_identity = j.agent("claude")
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
    nested_claude = claude.with_env(CODEX_THREAD_ID=second_thread)
    first = j.send(first_sender, "--reply", sender=sender)
    second = j.send(nested_codex, "--account", "codex", "--reply", sender=sender)
    third = j.send(third_sender, "--reply", sender=sender)
    claude_unrouted = j.send(nested_claude, "--account", "claude-code", "--reply", sender=sender)
    unrouted = j.send(codex, "--reply", sender=sender)
    with log.open("a") as log_file:
        process = start_service(log_file)
        try:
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

            identity_scope = hashlib.sha256(device_id(main).encode()).hexdigest()
            journal = home / ".local/state/harklight-agent" / identity_scope / "journal.sqlite3"
            if pi:
                pi_scope = hashlib.sha256(device_id(other).encode()).hexdigest()
                pi_journal = base.parent / pi_scope / "journal.sqlite3"
                exercise_pi(j, third_sender, phone, pi, sender, pi_journal, handed_chat)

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


def exercise_pi(j, agent, phone, pi, sender, journal, handed_chat):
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

    def confirm_reply(item, text, event):
        wait_until(lambda: delivery_state(event) == (1,),
                   f"{text} is durably handed off by the reply service")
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
                text = "held Pi Chat"
                held = send_reply(item, text)
                wait_until(lambda: process_checks.exists() and process_checks.stat().st_size > checks_before,
                           "the service checks for Pi processes before a closed-session resume")
                j.equal(delivery_state(held), (0,), "the service keeps the reply pending while Pi is open")
                j.check(proc.poll() is None and text not in file.read_text(),
                        "an open Pi without the extension keeps its transcript free of concurrent writes")

            confirm_reply(item, "held Pi Chat", held)
            j.check("held Pi Chat" in file.read_text(),
                    "the service resumes the exact saved conversation after the terminal exits")
        finally:
            model.shutdown()
            thread.join()



JOURNEYS = [Journey("AG-16 Agent reply service", ["feed"], run)]
