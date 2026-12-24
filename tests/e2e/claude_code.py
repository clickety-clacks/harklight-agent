"""A real, interactive Claude Code CLI in its own tmux server, with a clean profile.

The profile is the journey's own home: Claude Code starts there with onboarding done
and the journey's working folder trusted, and nothing from the computer's own
Claude Code settings. A test API key in ANTHROPIC_API_KEY is approved in that
profile without being written to any log.
"""
import glob
import json
import os
import shutil
import subprocess
import time

from harness import Failed, json_lines, wait_until

# Leave out the suite's own Harklight settings and any Claude Code session the
# suite itself runs inside.
DROPPED = ("HARKLIGHT_", "TIGHTBEAM_HARKLIGHT", "CLAUDECODE", "CLAUDE_CODE_SESSION_ID", "CLAUDE_CONFIG_DIR")


def missing():
    """Why a real Claude Code cannot run here, or None."""
    claude = os.environ.get("HARKLIGHT_E2E_CLAUDE")
    if not claude or not shutil.which("tmux"):
        return "HARKLIGHT_E2E_CLAUDE does not name a Claude Code binary, or tmux is missing"
    return None


class ClaudeCode:
    def __init__(self, j, label, cwd, env=None):
        self.j, self.cwd = j, cwd
        self.binary = os.environ["HARKLIGHT_E2E_CLAUDE"]
        self.server = f"{label}-{j.token}"
        os.makedirs(cwd, exist_ok=True)
        self.env = {k: v for k, v in os.environ.items() if not k.startswith(DROPPED)}
        self.env.update(HOME=j.home, **(env or {}))
        profile = {"hasCompletedOnboarding": True, "theme": "dark",
                   "projects": {cwd: {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}}}
        key = self.env.get("ANTHROPIC_API_KEY")
        if key:
            profile["customApiKeyResponses"] = {"approved": [key[-20:]], "rejected": []}
        path = f"{j.home}/.claude.json"
        if os.path.exists(path):
            with open(path) as f:
                profile = {**json.load(f), **profile}
        with open(path, "w") as f:
            json.dump(profile, f)
        os.makedirs(f"{j.home}/.claude", exist_ok=True)

    def tmux(self, *args, check=True):
        return subprocess.run(["tmux", "-L", self.server, *args], env=self.env, capture_output=True, text=True,
                              check=check)

    def command(self, *args):
        """Run `claude <args>` once in the profile, outside tmux."""
        self.j.log(f"$ claude {' '.join(args)}")
        done = subprocess.run([self.binary, *args], env=self.env, cwd=self.cwd, capture_output=True, text=True,
                              timeout=300, stdin=subprocess.DEVNULL)
        self.j.log(f"  exit {done.returncode}\n  {done.stdout[-3000:]}{done.stderr[-2000:]}")
        return done

    def start(self, *args):
        """Start Claude Code in tmux and wait for its prompt."""
        self.j.log(f"$ tmux new-session: claude {' '.join(args)}")
        self.tmux("new-session", "-d", "-s", "claude", "-x", "200", "-y", "50", "-c", self.cwd,
                  self.binary, *args)
        try:
            wait_until(lambda: self.idle(), "Claude Code's prompt", 90)
        except Failed:
            self.save("did not start")
            raise

    def stop(self):
        self.tmux("kill-session", "-t", "claude", check=False)

    def close(self):
        self.tmux("kill-server", check=False)

    def pane(self):
        return self.tmux("capture-pane", "-t", "claude", "-p", "-S", "-200", check=False).stdout

    def save(self, label):
        with open(f"{self.j.evidence}/claude-pane.txt", "a") as f:
            f.write(f"===== {label}\n{self.pane()}\n")

    def idle(self):
        """Claude Code shows its prompt and is not in a turn."""
        screen = self.pane()
        return ("for shortcuts" in screen or "mode on" in screen) and "esc to interrupt" not in screen

    def type(self, text):
        """Type a prompt or slash command and submit it."""
        self.j.log(f"> {text}")
        self.tmux("send-keys", "-t", "claude", "-l", text)
        time.sleep(1)  # let the input box take the text before Enter
        self.tmux("send-keys", "-t", "claude", "Enter")

    def keys(self, *keys):
        self.tmux("send-keys", "-t", "claude", *keys)

    # ---- the transcripts Claude Code keeps, one file per conversation
    def transcripts(self):
        """{conversation id: [transcript entries]}"""
        found = {}
        for path in glob.glob(f"{self.j.home}/.claude/projects/*/*.jsonl"):
            with open(path, encoding="utf-8") as f:
                found[os.path.basename(path)[:-len(".jsonl")]] = json_lines(f.read())
        return found

    def save_transcripts(self):
        folder = f"{self.j.evidence}/claude-transcripts"
        os.makedirs(folder, exist_ok=True)
        for path in glob.glob(f"{self.j.home}/.claude/projects/*/*.jsonl"):
            shutil.copy(path, folder)


def prompts(entries, *parts):
    """The user prompts in a transcript whose text holds every one of parts."""
    found = []
    for entry in entries:
        if entry.get("type") != "user":
            continue
        content = entry.get("message", {}).get("content")
        if isinstance(content, list):
            content = "\n".join(block.get("text", "") for block in content if isinstance(block, dict))
        if isinstance(content, str) and all(part in content for part in parts):
            found.append(content)
    return found


def tool_commands(entries):
    """Every shell command Claude ran with its Bash or Monitor tool."""
    found = []
    for entry in entries:
        if entry.get("type") != "assistant":
            continue
        for block in entry.get("message", {}).get("content") or []:
            if isinstance(block, dict) and block.get("type") == "tool_use":
                command = (block.get("input") or {}).get("command")
                if isinstance(command, str):
                    found.append(command)
    return found


def turn_ran(entries, *parts):
    """A user prompt holding every one of parts has an assistant reply after it."""
    for at, entry in enumerate(entries):
        if prompts([entry], *parts):
            return any(later.get("type") == "assistant" for later in entries[at + 1:])
    return False
