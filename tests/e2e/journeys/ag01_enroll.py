"""AG-01 Set up and enrol: setup, enrol, owner approval, named accounts, capabilities."""
import os
from pathlib import Path
import re
import socket
import sys

from harness import wait_until

from . import Journey, NotRun


def invitation(j, label):
    path = j.path(f"invite-{label}.json")
    j.fixture("owner", "invite", "--output", path)
    return path


def approve(j, code, sender_grant="app:e2e/"):
    j.fixture("owner", "approve", "--code", code, "--senders", sender_grant)


def setup_and_answer(j, computer, phone, args, answer="Ready"):
    """Run `setup`, approve the code it prints and answer its test question as the person."""
    running = computer.stream(*args)
    code = running.line(lambda t: "Code on device:" in t, "the approval code").split()[-1]
    approve(j, code)
    running.line(lambda t: "Sent a test question" in t, "the test question")

    def question():
        for item in phone.ok("inbox", "--limit", "50")["items"]:
            if item["terminal"] is None and item["message"]["title"] == "Harklight is connected":
                return item
        return None

    item = wait_until(question, "the test question in the person's inbox")
    phone.ok("answer", "--item-id", item["item_id"], "--request-revision", item["request_revision"],
             "--comment", answer)
    done = running.wait()
    j.equal(done.code, 0, "setup finishes after the person answers")
    j.check(f"Answer: {answer}" in done.out and
            ("Connected." in done.out or "Harklight account connected." in done.out),
            "setup reports the answer and confirms the account connected")
    return done


def run(j):
    server = j.server()
    phone = j.device()
    computer = j.client(name="computer")
    os.makedirs(f"{j.home}/.claude")
    os.makedirs(f"{j.home}/.codex")
    claude_skill = f"{j.home}/.claude/skills/harklight/SKILL.md"
    codex_skill = f"{j.home}/.agents/skills/harklight/SKILL.md"

    # Local capabilities need no identity, no Server and no journal.
    local = computer.ok("capabilities", "--local")
    j.equal((local["cli_features"]["progress_kind"], local["progress_wire"]), (True, "legacy"),
            "capabilities --local reports CLI features without a Server")
    j.equal(local["api_version"], "2026-12-12", "and the Harklight API version it speaks")
    unused = j.path("no-identity")
    computer.ok("--identity-dir", unused, "capabilities", "--local")
    j.check(not os.path.exists(unused), "and creates no identity")

    # An invalid invitation is refused before anything is created.
    short = computer.run("setup", "https://example.test/join#short")
    j.check(short.code != 0 and "short join link" in short.text and "invitation" not in short.text.lower(), "setup refuses a short link")

    first = invitation(j, "first")
    done = setup_and_answer(j, computer, phone, ["setup", first, "--label", j.unique("Computer")])
    for skill in (claude_skill, codex_skill):
        j.check(os.path.exists(skill) and skill in done.out, "setup installs the skill for each agent tool and says where")
    data = f"{j.home}/.local/share/harklight-agent"
    j.check(os.path.isdir(data), "setup saves the identity under the user's data directory")

    # Run again: shows the connection, refreshes the skill, asks nothing.
    with open(claude_skill) as f:
        installed = f.read()
    with open(claude_skill, "w") as f:
        f.write(installed.replace("\n# Harklight\n", "\n# Earlier\n"))
    again = computer.run("setup")
    j.equal(again.code, 0, "setup with an existing connection succeeds")
    j.check("Account name: default" in again.out and "Sent a test question" not in again.out,
            "a second setup shows the connection without asking again")
    with open(claude_skill) as f:
        j.equal(f.read(), installed, "a second setup refreshes the skill it installed")

    who = computer.ok("capabilities")
    j.check(who.get("server_id") and who["features"]["choice_notes"], "capabilities reports the Server it is enrolled on")

    sent = j.send(computer, "--choice", "Yes", kind="request", sender=j.sender("setup"))
    j.check(sent.item, "the new connection sends under any sender name")

    # A second account sits beside the first and is chosen by name.
    second = invitation(j, "second")
    setup_and_answer(j, computer, phone, ["setup", "--account", "work", second, "--label", j.unique("Computer")])
    purpose = j.unique("Questions about the team")
    computer.run("setup", "--account", "work", "--purpose", purpose)
    accounts = computer.ok("accounts")
    listed = {a["account"]: a for a in accounts["accounts"]}
    j.equal(sorted(listed), ["default", "work"], "accounts lists the first connection and the named one")
    j.equal(listed["work"]["purpose"], purpose, "accounts shows what the named account is for")
    j.equal([n for n, a in listed.items() if a["default"]], ["default"], "the first connection is the default")
    by_name = computer.ok("--account", "work", "journal-id")["journal_id"]
    default = computer.ok("journal-id")["journal_id"]
    j.check(by_name != default, "each account keeps its own journal")
    j.equal(computer.with_env(HARKLIGHT_ACCOUNT="work").ok("journal-id")["journal_id"], by_name,
            "HARKLIGHT_ACCOUNT selects the account")
    j.equal(computer.with_env(HARKLIGHT_ACCOUNT="work").ok("--account", "default", "journal-id")["journal_id"],
            default, "--account on the command line wins over HARKLIGHT_ACCOUNT")
    unknown = computer.refused("--account", "nowhere", "journal-id")
    j.check("nowhere" in unknown.text, "an unknown account name is refused")

    # Connection names: the default comes from the agent app and the computer.
    host = socket.gethostname().split(".")[0]
    no_harness = {"CLAUDECODE": "", "CODEX_THREAD_ID": "", "CODEX_CI": "", "HARKLIGHT_HARNESS": ""}

    def named(account, env, *extra):
        client = computer.with_env(**{**no_harness, **env})
        setup_and_answer(j, client, phone, ["setup", "--account", account, invitation(j, account), *extra])
        return seen_as(client.with_env(HARKLIGHT_ACCOUNT=account))

    def seen_as(agent):
        """The connection name the person sees on what this agent sends."""
        return j.item(phone, j.send(agent, "--reply").item)["via"]["label"]

    j.equal(named("claude", {"CLAUDECODE": "1"}), f"Claude Code on {host}",
            "setup without --label names the connection for Claude Code and this computer")
    j.equal(named("codex", {"CODEX_THREAD_ID": "thread-1", "CODEX_CI": "1"}), f"Codex on {host}",
            "setup without --label names the connection for Codex and this computer")
    j.equal(named("harness", {"HARKLIGHT_HARNESS": "tightbeam", "CLAUDECODE": "1"}), f"Tightbeam on {host}",
            "Tightbeam names its app through HARKLIGHT_HARNESS, ahead of Claude Code detection")
    j.equal(named("hostonly", {}), host, "with no app detected the connection is named for the computer")
    chosen = j.unique("My laptop")
    j.equal(named("explicit", {"CLAUDECODE": "1"}, "--label", chosen), chosen, "--label wins over the default")

    # Manual enrolment: start, approval by the owner, status.
    directory = j.path("manual-identity")
    manual = j.client({"HARKLIGHT_IDENTITY_DIR": directory,
                       "HARKLIGHT_CA_FILE": server["ca_file"],
                       "HARKLIGHT_AGENT_STATE_DIR": j.path("manual-state")}, name="manual")
    endpoint = ["--connect", server["connect"], "--name", server["name"], "--port", server["ports"]["enroll"]]
    started = manual.run("--device-port", server["ports"]["device"], "enroll", "start", *endpoint,
                         "--label", j.unique("Manual"))
    j.equal(started.code, 0, "enroll start succeeds")
    code = re.search(r"\b[A-Z2-7]{10}\b", started.text)
    j.check(code, "enroll start prints the code the owner matches")
    waiting = manual.run("enroll", "status", *endpoint)
    j.check("pending" in waiting.text, "enroll status says pending before approval")
    approve(j, code.group(0))
    approved = manual.run("enroll", "status", *endpoint)
    j.check(approved.code == 0 and "approved" in approved.text, "enroll status says approved after approval")
    manual.ok("--device-port", server["ports"]["device"], "capabilities")
    for name in os.listdir(directory):
        mode = os.stat(f"{directory}/{name}").st_mode & 0o077
        j.equal(mode, 0, f"identity file {name} is private")

    # enroll start without --label names the connection the same way.
    unnamed_dir = j.path("unnamed-identity")
    unnamed = manual.with_env(HARKLIGHT_IDENTITY_DIR=unnamed_dir, **{**no_harness, "CLAUDECODE": "1"})
    started = unnamed.run("--device-port", server["ports"]["device"], "enroll", "start", *endpoint)
    j.equal(started.code, 0, "enroll start succeeds without --label")
    j.check("Rename it on the Connections page" in started.err, "and says how to rename the connection")
    approve(j, re.search(r"\b[A-Z2-7]{10}\b", started.text).group(0))
    unnamed.run("enroll", "status", *endpoint)
    j.equal(seen_as(unnamed.with_env(HARKLIGHT_DEVICE_PORT=str(server["ports"]["device"]))),
            f"Claude Code on {host}", "enroll start without --label uses the app and computer name")

    # A missing device port is found before anything is created.
    portless_dir = j.path("portless-identity")
    portless = manual.with_env(HARKLIGHT_IDENTITY_DIR=portless_dir).run(
        "enroll", "start", *endpoint, "--label", j.unique("Portless"))
    j.check(portless.code != 0 and "--device-port" in portless.text and not os.path.exists(portless_dir),
            "enroll start without a device port stops before creating the identity directory")

    # Enrolment from an invitation, which the owner declines.
    declined = j.client({"HARKLIGHT_IDENTITY_DIR": j.path("declined-identity")}, name="declined")
    started = declined.run("enroll", "start", "--invitation", invitation(j, "declined"),
                           "--label", j.unique("Declined"))
    j.equal(started.code, 0, "enroll start --invitation succeeds with only the invitation")
    code = re.search(r"\b[A-Z2-7]{10}\b", started.text)
    j.check(code, "enroll start --invitation prints the code")
    j.fixture("owner", "decline", "--code", code.group(0))
    status = declined.run("enroll", "status")
    j.equal(status.json["state"], "declined", "enroll status says declined after the owner declines")

def read_bytes(path):
    with open(path, "rb") as f:
        return f.read()


def refresh_after_upgrade(j):
    """An upgraded Agent refreshes the skills setup installed the first time it runs."""
    old_agent = os.environ.get("HARKLIGHT_E2E_PREVIOUS_AGENT")
    if not old_agent:
        raise NotRun("needs HARKLIGHT_E2E_PREVIOUS_AGENT")
    j.server()
    # The person's phone is another computer, so its Agent never sees this one's skills.
    elsewhere = j.path("phone-home")
    os.makedirs(elsewhere)
    phone = j.device().with_env(HOME=elsewhere, XDG_DATA_HOME=f"{elsewhere}/.local/share",
                                XDG_STATE_HOME=f"{elsewhere}/.local/state", CODEX_HOME=f"{elsewhere}/.codex")
    old = j.client(name="old computer", binary=old_agent)
    os.makedirs(f"{j.home}/.claude")
    os.makedirs(f"{j.home}/.codex")
    os.makedirs(f"{j.home}/.pi/agent")
    os.makedirs(f"{j.home}/.gemini/antigravity-cli")
    claude_skill = f"{j.home}/.claude/skills/harklight/SKILL.md"
    codex_skill = f"{j.home}/.agents/skills/harklight/SKILL.md"
    pi_skill = f"{j.home}/.pi/agent/skills/harklight/SKILL.md"
    agy_skill = f"{j.home}/.gemini/config/skills/harklight/SKILL.md"
    other_skill = f"{j.home}/.claude/skills/mine/SKILL.md"
    os.makedirs(os.path.dirname(other_skill))
    with open(other_skill, "w") as f:
        f.write("---\nname: mine\n---\nMy own skill.\n")

    setup_and_answer(j, old, phone, ["setup", invitation(j, "older"), "--label", j.unique("Computer")])
    before = read_bytes(claude_skill)
    version_file = f"{j.home}/.local/state/harklight-agent/skill-version"
    previous_version = read_bytes(version_file)
    # Obtain the exact candidate text through its ordinary setup path, then
    # restore the prior installation before exercising automatic refresh.
    env = {}
    if sys.platform == "linux":
        # Exercise upgrade setup without connecting to the host's user manager.
        bin_dir = Path(j.home) / "bin"
        bin_dir.mkdir()
        for name, body in (("systemctl", "exit 0"), ("loginctl", "printf 'yes\\n'")):
            script = bin_dir / name
            script.write_text(f"#!/bin/sh\n{body}\n")
            script.chmod(0o700)
        env = {"PATH": f"{bin_dir}:{os.environ['PATH']}",
               "XDG_CONFIG_HOME": str(Path(j.home) / "config")}
        j.stands_in.append("systemd and logind")
    new = j.client(name="new computer", env=env)
    j.equal(new.run("setup").code, 0, "candidate setup supplies the expected owned skill")
    harness_skills = {
        "claude-code": (claude_skill, "Claude Code replies"),
        "codex": (codex_skill, "Codex replies"),
        "pi": (pi_skill, "Pi replies"),
        "antigravity": (agy_skill, "Antigravity replies"),
    }
    for harness, (path, heading) in harness_skills.items():
        export = new.run("skill", "--harness", harness)
        j.equal(export.code, 0, f"the {harness} skill can be exported")
        j.check(f"\n## {heading}\n" in export.out, f"the {harness} guide describes its delivery")
        j.check("read --session" in export.out and "listen --follow" in export.out,
                f"the {harness} guide documents the stdio interfaces")
        installed = read_bytes(path)
        j.equal(installed.replace(b"installed-by: harklight-agent setup\n", b"", 1),
                export.out.encode(), f"setup installs the {harness} variant in its own location")
    unused_identity = Path(j.home) / "skill-export-identity"
    unused_state = Path(j.home) / "skill-export-state"
    tightbeam = new.run("--identity-dir", unused_identity, "--state-dir", unused_state,
                       "skill", "--harness", "tightbeam")
    j.equal((tightbeam.code, tightbeam.err), (0, ""), "the Tightbeam skill exports offline")
    j.check("TIGHTBEAM_HARKLIGHT_SESSION" in tightbeam.out and "tightbeam harklight-capture" in tightbeam.out
            and "read --session" in tightbeam.out and "listen --follow" in tightbeam.out,
            "the Tightbeam guide covers capture and the existing stdio interfaces")
    j.check(not unused_identity.exists() and not unused_state.exists(),
            "export leaves the identity and state directories alone")

    expected = read_bytes(claude_skill)
    expected_pi = read_bytes(pi_skill)
    expected_agy = read_bytes(agy_skill)
    candidate_version = read_bytes(version_file)
    # A real earlier unmarked skill is recognized by its released hash.
    legacy = Path(__file__).resolve().parents[2] / "fixtures/unmarked-skill.md"
    Path(pi_skill).write_bytes(legacy.read_bytes())
    Path(agy_skill).write_bytes(before)
    # The person replaces the Codex Harklight skill with their own.
    Path(codex_skill).write_text("---\nname: harklight\n---\nMy own Harklight notes.\n")
    custom = {path: read_bytes(path) for path in (codex_skill, other_skill)}
    with open(claude_skill, "wb") as f:
        f.write(before)
    with open(version_file, "wb") as f:
        f.write(previous_version)

    # Upgrade may legitimately retain identical skill bytes.
    ran = new.run("journal-id")
    j.equal(ran.code, 0, "the first command after the upgrade succeeds")
    j.check(ran.json.get("journal_id"), "and prints its own result")
    j.equal(ran.err, "", "a refresh that succeeds prints nothing")
    after = read_bytes(claude_skill)
    j.equal(after, expected, "the upgraded skill exactly matches candidate setup, even when unchanged")
    j.equal(read_bytes(pi_skill), expected_pi, "automatic refresh replaces the earlier unmarked skill")
    j.equal(read_bytes(agy_skill), expected_agy, "automatic refresh gives Antigravity its matching guide")
    j.check(b"installed-by: harklight-agent setup" in after, "the skill remains Agent-owned")
    j.equal(read_bytes(version_file), candidate_version, "automatic refresh records the candidate version")
    j.check(candidate_version != previous_version, "the fixture upgrades distinct Agent versions")
    stale = before + b"\nAgent-owned stale fixture text.\n"
    with open(claude_skill, "wb") as f:
        f.write(stale)
    os.remove(version_file)
    j.equal(new.run("journal-id").code, 0, "a command refreshes stale Agent-owned bytes")
    j.equal(read_bytes(claude_skill), expected, "stale owned bytes are replaced with exact candidate text")
    for path, text in custom.items():
        j.equal(read_bytes(path), text, f"a skill setup did not install is unchanged: {path}")
    new.ok("journal-id")
    again = new.run("setup")
    j.equal(again.code, 0, "setup after the upgrade succeeds")
    j.equal(read_bytes(claude_skill), after, "the refreshed skill is the one setup installs")
    for path, text in custom.items():
        j.equal(read_bytes(path), text, f"and setup leaves the person's skill unchanged: {path}")

    # A refresh that fails reports it and the command still runs; the next run tries again.
    j.check(os.path.exists(version_file), "the Agent records the version whose skills it installed")
    os.remove(version_file)
    with open(claude_skill, "wb") as f:
        f.write(stale)
    directory = os.path.dirname(claude_skill)
    os.chmod(directory, 0o555)
    try:
        failed = new.run("journal-id")
    finally:
        os.chmod(directory, 0o755)
    j.equal(failed.code, 0, "a failed refresh does not stop the command")
    j.check(failed.json.get("journal_id"), "the command prints its own result")
    j.check("Could not refresh the Harklight skill" in failed.err and claude_skill in failed.err,
            "and says which skill it could not refresh")
    j.equal(read_bytes(claude_skill), stale, "the skill is left as it was")
    retried = new.run("journal-id")
    j.equal((retried.code, retried.err), (0, ""), "the next command refreshes it quietly")
    j.equal(read_bytes(claude_skill), after, "with the new version's text")

    # An older copy on the same computer runs after a newer one: it leaves the newer
    # copy's skill and record alone, until setup is run by hand.
    with open(claude_skill, "wb") as f:
        f.write(stale)
    with open(version_file, "w") as f:
        f.write("999.0.0")
    older = new.run("journal-id")
    j.equal((older.code, older.err), (0, ""), "an older copy's command runs quietly")
    j.equal(read_bytes(claude_skill), stale, "an older copy leaves a newer copy's skill alone")
    j.equal(read_bytes(version_file), b"999.0.0", "and the newer copy's record")
    j.equal(new.run("setup").code, 0, "setup by hand succeeds")
    j.equal(read_bytes(claude_skill), after, "and installs this copy's skill")

    # A program that bundles its own copy (Tightbeam does) runs it with its own
    # identity and state directories. That copy leaves the person's skills and
    # skill-version record alone.
    with open(claude_skill, "wb") as f:
        f.write(stale)
    with open(version_file, "w") as f:
        f.write("0.0.1")
    bundled = j.agent("bundled").with_env(HARKLIGHT_AGENT_STATE_DIR=j.path("bundled-state"))
    ran = bundled.run("journal-id")
    j.equal((ran.code, ran.err), (0, ""), "a bundled copy's command runs quietly")
    j.equal(read_bytes(claude_skill), stale, "a bundled copy leaves the person's skill alone")
    j.equal(read_bytes(version_file), b"0.0.1", "and the person's skill-version record")


JOURNEYS = [Journey("AG-01 set up and enrol", ["enroll"], run),
            Journey("AG-01b skill refresh after an upgrade", ["enroll"], refresh_after_upgrade)]
