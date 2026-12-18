"""AG-21 A real, interactive Claude Code CLI (v2.1.352 or later, MCP events on) subscribes to
the `harklight.activity` event from `harklight-agent mcp`, sits idle, and starts a turn that
reports the person's Chat when it arrives.

Set HARKLIGHT_E2E_CLAUDE to the `claude` binary; tmux is needed. Claude Code gets only the
stack identity's connection, never another Harklight setting."""
import json
import os
import shutil
import subprocess
import time

from harness import Failed, wait_until

from . import Journey, NotRun


def run(j):
    claude = os.environ.get("HARKLIGHT_E2E_CLAUDE")
    if not claude or not shutil.which("tmux"):
        raise NotRun("HARKLIGHT_E2E_CLAUDE does not name a Claude Code binary, or tmux is missing")
    agent, phone = j.agent(), j.device()
    sent = j.send(agent, "--choice", "Yes", "--choice", "No")
    data = f"{j.home}/.local/share"
    config = f"{j.work}/mcp.json"
    with open(config, "w") as f:
        json.dump({"mcpServers": {"harklight": {
            "type": "stdio", "command": agent.binary, "args": ["mcp"],
            "env": {**agent.env, "HARKLIGHT_MCP_TASKS": "1", "XDG_DATA_HOME": data}}}}, f)
    os.makedirs(f"{j.work}/cwd")
    name = f"ag21-{j.token}"
    clean = [f"-u {k}" for k in os.environ if k.startswith(("HARKLIGHT_", "TIGHTBEAM_HARKLIGHT"))]
    command = (f"env {' '.join(clean)} XDG_DATA_HOME={data} CLAUDE_CODE_EXPERIMENTAL_MCP_EVENTS=1 "
               f"CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=0 {claude} --mcp-config {config} --strict-mcp-config "
               "--model sonnet")
    j.log(f"$ tmux new-session {name}: {command}")
    subprocess.run(["tmux", "new-session", "-d", "-s", name, "-x", "200", "-y", "50", "-c", f"{j.work}/cwd",
                    command], check=True)

    def keys(*keys):
        subprocess.run(["tmux", "send-keys", "-t", name, *keys], check=True)

    def pane():
        return subprocess.run(["tmux", "capture-pane", "-t", name, "-p", "-S", "-200"], capture_output=True,
                              text=True).stdout

    def save(label):
        with open(f"{j.evidence}/claude-pane.txt", "a") as f:
            f.write(f"===== {label}\n{pane()}\n")

    try:
        wait_until(lambda: "trust this folder" in pane() or "mode on" in pane(), "Claude Code to start", 60)
        if "trust this folder" in pane():
            time.sleep(3)
            keys("Up", "Enter")
            wait_until(lambda: "mode on" in pane(), "Claude Code's prompt", 60)
        keys(f"Subscribe to the harklight.activity event with session {sent.session}. "
             "When it delivers something, quote the person's text exactly.")
        time.sleep(3)
        keys("Enter")
        wait_until(lambda: "allow Claude to subscribe" in pane(), "the subscription permission prompt", 120)
        save("permission prompt")
        time.sleep(2)
        keys("Down")
        time.sleep(1)
        keys("Enter")
        wait_until(lambda: "1 monitor" in pane(), "the subscription to start", 90)
        time.sleep(10)
        save("subscribed and idle")
        text = f"teal-{j.token}"
        phone.ok("person-reply", "--item-id", sent.item, "--text", text)
        wait_until(lambda: pane().count(text) >= 1, "Claude to report the person's Chat", 180)
        save("turn started by the event")
        j.check(True, "the idle Claude Code session started a turn that reported the person's Chat")
    except Failed:
        save("failure")
        raise
    finally:
        subprocess.run(["tmux", "kill-session", "-t", name], capture_output=True)


JOURNEYS = [Journey("AG-21 a real interactive Claude Code subscribes to the activity event", ["mcp"], run)]
