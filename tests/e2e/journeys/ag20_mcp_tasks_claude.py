"""AG-20 A real Claude Code CLI (v2.1.319 or later) calls `listen` through `harklight-agent mcp`
as an MCP task, and is told when the person chats, without a new prompt.

Set HARKLIGHT_E2E_CLAUDE to the `claude` binary. Claude Code runs against the test Server only:
it gets the stack identity's connection and no other Harklight settings."""
import json
import os
import queue
import subprocess
import threading
import time

from harness import Failed

from . import Journey, NotRun


def run(j):
    claude = os.environ.get("HARKLIGHT_E2E_CLAUDE")
    if not claude:
        raise NotRun("HARKLIGHT_E2E_CLAUDE does not name a Claude Code binary")
    agent, phone = j.agent(), j.device()
    data = f"{j.home}/.local/share"
    config = f"{j.work}/mcp.json"
    with open(config, "w") as f:
        json.dump({"mcpServers": {"harklight": {
            "type": "stdio", "command": agent.binary, "args": ["mcp"],
            "env": {**agent.env, "HARKLIGHT_MCP_TASKS": "1", "XDG_DATA_HOME": data}}}}, f)
    os.makedirs(f"{j.work}/cwd")
    environment = {k: v for k, v in os.environ.items() if not k.startswith(("HARKLIGHT_", "TIGHTBEAM_HARKLIGHT"))}
    environment.update(CLAUDE_AUTO_BACKGROUND_TASKS="1", XDG_DATA_HOME=data)
    command = [claude, "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
               "--mcp-config", config, "--strict-mcp-config", "--no-session-persistence",
               "--allowedTools", "mcp__harklight__send,mcp__harklight__listen", "--model", "sonnet"]
    j.log("$ claude " + " ".join(command[1:]))
    process = subprocess.Popen(command, cwd=f"{j.work}/cwd", env=environment, stdin=subprocess.PIPE,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    lines = queue.Queue()
    threading.Thread(target=lambda: [lines.put(line) for line in process.stdout], daemon=True).start()
    errors = []
    threading.Thread(target=lambda: [errors.append(line) for line in process.stderr], daemon=True).start()
    transcript = open(f"{j.evidence}/claude-transcript.jsonl", "w")

    def watch(found, what, deadline):
        end = time.time() + deadline
        while time.time() < end:
            try:
                line = lines.get(timeout=1)
            except queue.Empty:
                if process.poll() is not None:
                    break
                continue
            transcript.write(line)
            transcript.flush()
            try:
                message = json.loads(line)
            except ValueError:
                continue
            value = found(message)
            if value:
                return value
        raise Failed(f"Claude Code did not show {what}: {''.join(errors)[-500:]}")

    title = j.unique("Which colour?")
    prompt = (f"Use the harklight MCP tools. First call send with type request, title '{title}', reply true and "
              "session new. Then call listen for that session to wait for the person's answer. When the "
              "person's reply arrives, tell me exactly what they said, in one line starting with GOT:.")
    process.stdin.write(json.dumps({"type": "user", "message": {"role": "user", "content": prompt}}) + "\n")
    process.stdin.flush()

    started = {}

    def listen_started(message):
        content = message.get("message", {}).get("content")
        if not isinstance(content, list):
            return None
        for block in content:
            if message["type"] == "assistant" and block.get("type") == "tool_use" and block["name"].endswith("listen"):
                started["id"] = block["id"]
            if message["type"] == "user" and block.get("type") == "tool_result" and block.get("tool_use_id") == started.get("id"):
                return json.dumps(block)

    background = watch(listen_started, "listen's result", 180)
    j.check("server-side task" in background and "background" in background,
            "Claude Code moves listen to a background MCP task: " + background[:300])
    item = next(i for i in phone.ok("inbox", "--limit", "20")["items"] if i["message"]["title"] == title)["item_id"]
    phone.ok("person-reply", "--item-id", item, "--text", "teal, definitely teal")

    def heard(message):
        content = message.get("message", {}).get("content")
        if message.get("type") == "assistant" and isinstance(content, list):
            return next((b["text"] for b in content if b.get("type") == "text" and "GOT:" in b["text"]), None)

    said = watch(heard, "the person's chat", 240)
    j.check("teal, definitely teal" in said, "Claude is told the person's chat without a new prompt: " + said)
    process.stdin.close()
    try:
        process.wait(30)
    except subprocess.TimeoutExpired:
        process.terminate()
    transcript.close()


JOURNEYS = [Journey("AG-20 a real Claude Code CLI waits on listen as an MCP task", ["mcp"], run)]
