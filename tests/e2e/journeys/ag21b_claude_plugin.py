"""AG-21b The Harklight plugin for Claude Code (clickety-clacks/harklight-claude-plugin) brings
each answer, Chat, Seen and No comment to the real, interactive Claude Code conversation that
sent the message, as exactly one new turn, with no listening or polling.

Claude Code runs in tmux with the plugin installed into a clean profile, and sends through the
Agent's `claude-code` account. The Agent's reply service runs from the Agent under test. The
person answers and chats around `/clear`, `/resume` and a restart of Claude Code; a reply that
comes while the conversation is closed arrives when it is open again.

Set HARKLIGHT_E2E_CLAUDE to the `claude` binary and HARKLIGHT_E2E_CLAUDE_PLUGIN to a checkout of
the plugin at the revision under test; tmux is needed. `run` takes the stack Server to use.
With HARKLIGHT_E2E_HOSTED_STACK set it runs on a Hosted stack instead (see `Journey.hosted`)."""
from contextlib import closing
import hashlib
import json
import os
import shlex
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
from uuid import uuid4

from claude_code import ClaudeCode, missing, prompts, tool_commands, turn_ran
from harness import Failed, wait_until

from . import Journey, NotRun
from .ag12_owners import device_id

ACCOUNT = "claude-code"
# The Agent commands that fetch replies rather than wait to be handed them.
POLLING = {"listen", "read"}


def run(j, server="main"):
    plugin = os.environ.get("HARKLIGHT_E2E_CLAUDE_PLUGIN")
    why = missing() or (None if plugin else "HARKLIGHT_E2E_CLAUDE_PLUGIN does not name a plugin checkout")
    if why:
        raise NotRun(why)
    if sys.platform != "linux":
        raise NotRun("this journey stubs the Linux systemd user commands")
    commit = subprocess.run(["git", "-C", plugin, "rev-parse", "HEAD"], capture_output=True,
                            text=True).stdout.strip() or "unknown"

    if os.environ.get("HARKLIGHT_E2E_HOSTED_STACK"):
        # The Hosted leg: a fresh Hosted account, the person in its Web inbox.
        enrolled, phone = j.hosted("claude")
    else:
        enrolled, phone = j.agent("claude", server=server), j.device(server=server)
    home = Path(j.home)
    bin_dir = home / "bin"
    bin_dir.mkdir()
    config = home / "system-config"
    commands = Path(j.evidence) / "agent-commands.log"

    def script(name, contents):
        path = bin_dir / name
        path.write_text(contents)
        path.chmod(0o700)

    # The reply service runs from this journey, so no real service on the host is touched.
    script("systemctl", f'#!/bin/sh\nprintf "%s\\n" "$*" >> "{j.path("service-manager.log")}"\n')
    script("loginctl", "#!/bin/sh\nprintf 'yes\\n'\n")
    script("systemd-run", '#!/bin/sh\nshift 3\nexec "$@"\n')
    # Every Agent command run in Claude Code, by Claude or by the plugin, is logged here.
    script("harklight-agent", f'#!/bin/sh\nprintf "%s\\n" "$*" >> "{commands}"\nexec "{enrolled.binary}" "$@"\n')
    j.stands_in.append("systemd and logind")
    env = {"PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}", "XDG_CONFIG_HOME": str(config),
           "XDG_DATA_HOME": f"{home}/.local/share", "XDG_STATE_HOME": f"{home}/.local/state"}

    # The `claude-code` account, connected to this Server, in the journey's own home.
    identity = home / ".local/share/harklight-agent/accounts" / ACCOUNT / "identity"
    shutil.copytree(enrolled.env["HARKLIGHT_IDENTITY_DIR"], identity)
    shutil.copyfile(enrolled.env["HARKLIGHT_CA_FILE"], identity / "invitation-ca.pem")
    server_file = identity / "server.json"
    server_json = json.loads(server_file.read_text())
    server_json["device_port"] = int(enrolled.env["HARKLIGHT_DEVICE_PORT"])
    server_file.write_text(json.dumps(server_json))
    plain = j.client(env=env, name="computer")
    j.equal(plain.with_env(HARKLIGHT_ACCOUNT=ACCOUNT).run("setup").code, 0, "setup of the claude-code account succeeds")
    journal = (home / ".local/state/harklight-agent" / hashlib.sha256(device_id(enrolled).encode()).hexdigest()
               / "journal.sqlite3")

    def pending(item):
        """The reply service holds an update for item that it has not handed over."""
        if not journal.exists():
            return False
        with closing(sqlite3.connect(journal)) as db:
            return db.execute("SELECT COUNT(*) FROM wake_updates WHERE item = ? AND delivered = 0", (item,)).fetchone()[0] > 0

    claude = ClaudeCode(j, "ag21b", f"{j.work}/cwd", env=env)
    j.check(claude.command("plugin", "marketplace", "add", plugin).returncode == 0,
            "the plugin's marketplace is added to the clean Claude Code profile")
    j.check(claude.command("plugin", "install", "harklight@harklight").returncode == 0,
            f"the plugin at {commit} installs into the clean Claude Code profile")

    conversation = str(uuid4())
    channel = Path(f"/tmp/harklight-claude-{conversation}/channel.sock")
    options = ["--model", "sonnet", "--allowedTools", f"Bash(harklight-agent --account {ACCOUNT}:*)"]
    events = []  # (what happened, the text that identifies its turn)
    chats = 0

    def delivered(what, *parts):
        def arrived():
            return prompts(claude.transcripts().get(conversation, []), *parts)

        wait_until(arrived, f"{what} to start a turn in the conversation that sent it", 180)
        wait_until(lambda: turn_ran(claude.transcripts().get(conversation, []), *parts) and claude.idle(),
                   f"Claude to finish the turn {what} started", 180)
        claude.save(what)
        events.append((what, parts))

    def chat(item, when):
        nonlocal chats
        chats += 1
        text = f"teal-{j.token}-{chats}"
        phone.ok("person-reply", "--item-id", item, "--text", text)
        return f"the Chat {when}", f"Chat: {text}"

    log = open(f"{j.evidence}/agent-service.log", "a")
    service = subprocess.Popen([plain.binary, "service", "run"], env=plain.environ(), stdin=subprocess.DEVNULL,
                               stdout=log, stderr=log)
    try:
        claude.start("--session-id", conversation, *options)
        wait_until(channel.exists, "the plugin to open the conversation's channel", 60)
        claude.save("started")

        # 1. The conversation sends; the person chats and answers.
        sender = j.sender()
        titles = {name: j.unique(f"Plugin {name}") for name in ("first", "second", "seen", "no-comment")}
        kinds = {"first": "--type request --choice Yes --choice No --reply",
                 "second": "--type request --choice Yes --choice No --reply",
                 "seen": "--type fyi", "no-comment": "--type request --reply"}
        command = " && ".join(f"harklight-agent --account {ACCOUNT} send --session new --sender-id {sender} "
                              f"--title '{titles[name]}' {kinds[name]}" for name in titles)
        claude.type(f"Run this one Bash command exactly as written, then end your turn: {command}")

        def sent():
            found = {}
            for item in phone.ok("inbox", "--limit", "100")["items"]:
                for name, title in titles.items():
                    if title in json.dumps(item):
                        found[name] = item["item_id"]
            return found if len(found) == len(titles) else None

        items = wait_until(sent, "the messages Claude Code sent", 240)
        wait_until(claude.idle, "Claude to end the turn that sent the messages", 180)
        claude.save("sent")
        ran = tool_commands(claude.transcripts().get(conversation, []))
        j.check(all(any(title in each for each in ran) for title in titles.values()),
                "the messages were sent from the Claude Code conversation")

        delivered(*chat(items["first"], "on the first request"))
        phone.ok("answer", "--item-id", items["first"], "--request-revision", "1", "--choice", "choice-1")
        delivered("the answer to the first request", "Answer: Yes", f"item {items['first']}")

        # 2. /clear opens a new conversation; a Chat then waits for the one that asked.
        claude.type("/clear")
        wait_until(lambda: not channel.exists(), "the sending conversation's channel to close after /clear", 60)
        wait_until(claude.idle, "Claude Code's prompt after /clear", 60)
        closed_chat = chat(items["second"], "sent after /clear")
        wait_until(lambda: pending(items["second"]), "the reply service to hold the Chat while the channel is closed")
        j.check(not any(prompts(entries, closed_chat[1]) for entries in claude.transcripts().values()),
                "the Chat sent after /clear starts no turn in the new conversation")

        # 3. /resume returns to the sending conversation: the held Chat arrives, then an answer.
        claude.type(f"/resume {conversation}")
        wait_until(channel.exists, "the sending conversation's channel to open again after /resume", 60)
        delivered(*closed_chat)
        phone.ok("answer", "--item-id", items["second"], "--request-revision", "1", "--choice", "choice-2")
        delivered("the answer to the second request", "Answer: No", f"item {items['second']}")

        # 4. Claude Code is killed and started again on the same conversation.
        claude.stop()
        wait_until(lambda: not channel.exists(), "the channel to close when Claude Code is killed", 60)
        down_chat = chat(items["no-comment"], "sent while Claude Code was not running")
        wait_until(lambda: pending(items["no-comment"]), "the reply service to hold the Chat while Claude Code is down")
        claude.start("--resume", conversation, *options)
        wait_until(channel.exists, "the channel to open again after Claude Code restarts", 60)
        delivered(*down_chat)
        delivered(*chat(items["no-comment"], "after Claude Code restarted"))

        # 5. Seen and No comment.
        # An FYI's Seen is its answer (as in AG-04).
        phone.ok("answer", "--item-id", items["seen"], "--request-revision", "1", "--choice", "seen")
        delivered("Seen on the FYI", "Answer: Seen", f"item {items['seen']}")
        phone.ok("answer", "--item-id", items["no-comment"], "--request-revision", "1")
        delivered("No comment on the last request", "Answer: No comment", f"item {items['no-comment']}")

        transcripts = claude.transcripts()
        for what, parts in events:
            turns = {cid: len(prompts(entries, *parts)) for cid, entries in transcripts.items()}
            j.equal({cid: n for cid, n in turns.items() if n}, {conversation: 1},
                    f"{what} started exactly one turn, in the conversation that sent the message")
        ran = [each for entries in transcripts.values() for each in tool_commands(entries)]
        polled = [each for each in ran if POLLING & set(agent_subcommands(each))]
        j.equal(polled, [], "Claude ran no Agent listen or read command")
        called = commands.read_text().splitlines() if commands.exists() else []
        j.equal([line for line in called if subcommand(line.split()) in POLLING], [],
                "the Agent log shows no listen or read command from Claude Code")
    except Failed:
        claude.save("failure")
        raise
    finally:
        claude.close()
        claude.save_transcripts()
        service.terminate()
        try:
            service.wait(timeout=10)
        except subprocess.TimeoutExpired:
            service.kill()
        log.close()
        for cid in claude.transcripts():
            shutil.rmtree(f"/tmp/harklight-claude-{cid}", ignore_errors=True)


def subcommand(words):
    """The Agent subcommand in its arguments, after any options and their values."""
    at = 0
    while at < len(words) and words[at].startswith("--"):
        at += 1 if "=" in words[at] else 2
    return words[at] if at < len(words) else None


def agent_subcommands(command):
    """The subcommand of each `harklight-agent` a shell command runs. Quoted text, such
    as a reply's body, is one word, so its wording is never read as a subcommand."""
    lexer = shlex.shlex(command, posix=True, punctuation_chars=True)
    lexer.whitespace_split = True
    try:
        words = list(lexer)
    except ValueError:
        words = command.split()
    found, part = [], []
    for word in words + [";"]:
        if word and all(c in "();<>|&" for c in word):
            for at, each in enumerate(part):
                if each.rsplit("/", 1)[-1] == "harklight-agent":
                    found.append(subcommand(part[at + 1:]))
            part = []
        else:
            part.append(word)
    return found


JOURNEYS = [Journey("AG-21b the Claude Code plugin brings each reply to the conversation that asked, as one turn",
                    ["feed", "chat"], run)]
