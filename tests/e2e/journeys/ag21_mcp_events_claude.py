"""AG-21 A real, interactive Claude Code CLI (v2.1.352 or later, MCP events on) subscribes to
the `harklight.activity` event from `harklight-agent mcp`, sits idle, and starts a turn that
reports the person's Chat when it arrives.

Set HARKLIGHT_E2E_CLAUDE to the `claude` binary; tmux is needed. Claude Code starts from a clean
profile and gets only the stack identity's connection, never another Harklight setting."""
import json
import os
import time

from claude_code import ClaudeCode, missing
from harness import Failed, wait_until

from . import Journey, NotRun


def run(j):
    why = missing()
    if why:
        raise NotRun(why)
    if os.environ.get("ANTHROPIC_API_KEY"):
        # Claude Code offers MCP event subscriptions (public beta) only to a claude.ai sign-in on a
        # Pro, Max or Ultra plan; signed in with an API key it has no subscribe tool.
        raise NotRun("Claude Code is signed in with an API key; MCP event subscriptions need a claude.ai "
                     "sign-in on a Pro, Max or Ultra plan")
    agent, phone = j.agent(), j.device()
    sent = j.send(agent, "--choice", "Yes", "--choice", "No")
    data = f"{j.home}/.local/share"
    config = f"{j.work}/mcp.json"
    with open(config, "w") as f:
        json.dump({"mcpServers": {"harklight": {
            "type": "stdio", "command": agent.binary, "args": ["mcp"],
            "env": {**agent.env, "XDG_DATA_HOME": data}}}}, f)
    claude = ClaudeCode(j, "ag21", f"{j.work}/cwd", env={
        "XDG_DATA_HOME": data, "CLAUDE_CODE_EXPERIMENTAL_MCP_EVENTS": "1", "CLAUDE_CODE_EXPERIMENTAL_CODE_MODE": "0"})
    pane = claude.pane

    try:
        claude.start("--mcp-config", config, "--strict-mcp-config", "--model", "sonnet")
        claude.type(f"Subscribe to the harklight.activity event with session {sent.session}. "
                    "When it delivers something, quote the person's text exactly.")
        wait_until(lambda: "allow Claude to subscribe" in pane(), "the subscription permission prompt", 120)
        claude.save("permission prompt")
        time.sleep(2)
        claude.keys("Down")
        time.sleep(1)
        claude.keys("Enter")
        wait_until(lambda: "1 monitor" in pane(), "the subscription to start", 90)
        time.sleep(10)
        claude.save("subscribed and idle")
        text = f"teal-{j.token}"
        phone.ok("person-reply", "--item-id", sent.item, "--text", text)
        wait_until(lambda: pane().count(text) >= 1, "Claude to report the person's Chat", 180)
        claude.save("turn started by the event")
        j.check(True, "the idle Claude Code session started a turn that reported the person's Chat")
    except Failed:
        claude.save("failure")
        raise
    finally:
        claude.close()


JOURNEYS = [Journey("AG-21 a real interactive Claude Code subscribes to the activity event", ["mcp"], run)]
