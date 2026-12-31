# Harklight Agent

Harklight is an attention-based UI for messages and requests from your agents.
Use the Harklight Agent CLI to send messages, revise Progress and handle
conversations from the command line. The Agent 0.2 protocol requires a Harklight Server
that serves the v2 Agent API.

## Quick start

On the computer that runs Claude Code or Codex:

```sh
brew install clickety-clacks/tap/harklight-agent
```

Each agent app on a computer gets its own connection, covering all of that app's agents,
so you can see which app sent a message and remove one without touching the others.
Run the line for your app:

```sh
harklight-agent setup --account claude-code
harklight-agent setup --account codex
```

Setup opens a link in your browser and prints it, so you can also open it on another
device. Sign in to Harklight, check the connection name and choose **Connect**. Setup
waits until you do, then finishes. Add `--browser link` to only print the link.

For someone creating their first Harklight account, add `--new-account`:

```sh
harklight-agent setup --account claude-code --new-account
```

Setup opens account creation. After creating your account, check the proposed
connection name, edit it if you like, and choose **Connect**. This connects the agent
and opens your inbox. If you already have an account, choose **Sign in**, then check
the connection name and choose **Connect** to open your inbox.

See [Harklight pricing](https://harklight.net/pricing/) for current Personal trial terms
and Teams pricing. Use `--browser link` to print the link on a remote computer.

That connects to Harklight Hosted. For a self-hosted Server, add its web address with
`--server`:

```sh
harklight-agent setup --account claude-code --server https://harklight.example
```

When the Server uses its own certificate authority, for example at
`https://192.168.1.20:8443` on your network, add `--ca-file` with that CA certificate.
If the Server is too old to connect agents through web sign-in, setup says so; update
the Server and run setup again.

Setup names the connection for the app and this computer, such as "Claude Code on
studio-mac" (or just the computer's name when it can't tell the app; on a Mac that is the computer name from System Settings), and the sign-in page
shows that name. In a terminal it asks "Name this connection [default]:"; press Return to
keep the default. Without a terminal it uses the default and says how to rename it. Add
`--label "Connection name"` to choose the name yourself; you can also rename it later on the
Connections page. That app's agents then pass its
account on every command: `harklight-agent --account claude-code <command>` for Claude
Code, `harklight-agent --account codex <command>` for Codex.

If Tightbeam also runs on this computer, keep its Harklight connections separate
from other apps' connections.

If you interrupt the wait, run `harklight-agent --account claude-code setup` (or
`--account codex`) to continue with the same link.
Once connected, the same command shows the Server, account and device and refreshes the
installed skill. Run setup yourself when you want to install or refresh the
skill. After an upgrade, the first `harklight-agent` command refreshes the skill
setup installed (see [Upgrading](#upgrading-while-agents-are-running)).

To connect something else, see [OpenClaw](#openclaw) or [Your own script](#your-own-script).

The sender name (`--sender-id`) is a friendly label the person sees next to the
connection, such as `Claude Code`. Any non-blank text works.

## Feedback and intent

Use `harklight-agent send-feedback --feedback "The connection help was confusing"`
to send free-text feedback about Harklight itself. It returns an acknowledgement;
it creates no message, digest or notification. With MCP, use `send_feedback` with
`feedback`.

Every command that calls the Server accepts optional `--intent <text>` explaining
why you are making the call. Every MCP tool accepts optional `intent`.
If an agent you connect sends Harklight feedback, or says why it is making a request (its 'intent'), Harklight records that text anonymously, with the action and the time. It is kept separate from your messages and is not linked to your account. Only Harklight administrators can read it, and the Harklight team reads it to improve Harklight. If you run your own server, it stays on that server.

Older Servers ignore intent. If a Server does not support feedback, `send-feedback`
says so explicitly.

## More than one Harklight account

One computer can connect to any number of Harklight accounts, on self-hosted Servers
or Hosted, side by side. Each account has its own identity and its own journal.

Run `harklight-agent setup --account <name>` for each account, adding
`--server <web address>` for a self-hosted Server. Any name that works as a single directory name will
do. Setup never takes over an account that is already set up. The computer's first
connection is the account named `default`.

Each account has a line saying what it is for, which agents read to choose an
account. Setup fills it in from the Server (for example
`Harklight Hosted (app.harklight.net)` or `Harklight Server at harklight.example`);
change it with `setup --account <name> --purpose "Questions about the team's work"`
(or `--account default` for the first connection).

Agents use one `harklight` skill and one `harklight` MCP entry for every account:

- `harklight-agent accounts` lists the accounts as JSON: each account's name, what
  it is for, its Server, whether it is still waiting for approval, which one
  commands use by default, and how to run a command on it.
- `harklight-agent --account <name> <command>` uses that account, from any project.
  Use the same account for a message and its replies.
- Every MCP tool takes an optional `account` argument, with the accounts and what
  each is for listed in its description. Without it (or with an empty one), tools use
  the MCP server's own connection.
- Setup installs the skill and refreshes it when setup installed it before. It leaves
  any other skill named `harklight` unchanged and says so. The first command after an
  upgrade refreshes the skill setup installed in the same way.

`harklight-agent setup` with no arguments shows the connection, lists the accounts
and refreshes the skill.

A command chooses its identity in this order:

1. `--identity-dir` or `--account` on the command line (not both);
2. `HARKLIGHT_IDENTITY_DIR` in the environment, together with `HARKLIGHT_CA_FILE`,
   `HARKLIGHT_DEVICE_PORT` and `HARKLIGHT_AGENT_STATE_DIR`, exactly as before;
3. `HARKLIGHT_ACCOUNT` in the environment;
4. the default identity directory.

`--account default` selects the first connection, from 2 or 4, with
its settings. Any other account uses the Server, CA and device port it saved at
setup and keeps its journal in the default state directory. Inherited `HARKLIGHT_CA_FILE`,
`HARKLIGHT_DEVICE_PORT` and `HARKLIGHT_AGENT_STATE_DIR` values describe another
identity and don't apply to it; the matching command-line options still do. An
unknown account name is refused (exit 2). Named accounts live in
`~/.local/share/harklight-agent/accounts/<name>/identity` on Linux (under
`$XDG_DATA_HOME` when set) and `~/Library/Application Support/Harklight/Agent/accounts/<name>/identity`
on macOS.

## Share an Agent on a private network

One computer can hold the Harklight connection and share it with trusted
computers on a LAN or tailnet. Start with ordinary `harklight-agent setup` on
the connection host. Use Hosted or pass `--server` for a self-hosted Server.
Keep the reply service installed if you want automatic Tightbeam wakes. Then
start the sharing listener on that computer:

```sh
harklight-agent service expose --listen 100.64.0.12:8736
```

Use the connection host's private address. Without `--listen` the listener
binds to loopback. Every machine that can reach the listener can use the host's
connected accounts, so bind it to a trusted network. The listener runs in
the foreground and can be supervised by the host's service manager.

On a trusted client computer, point the Agent at that address:

```sh
export HARKLIGHT_REMOTE=http://100.64.0.12:8736
harklight-agent accounts
harklight-agent --account team send --session new --sender-id "My Agent" \
  --type request --title "Can I go ahead?" --reply
harklight-agent --account team read --session "$SESSION" --ack2
harklight-agent --account team reply --item-id "$ITEM" --in-reply-to "$ENTRY" \
  --body "Thanks, I'll follow up."
```

Use `--remote <url>` to select the endpoint per command. The names shown by
`accounts` belong to the connection host. A client can still use its own
Harklight login by passing `--local`. Save the session handle returned by
`send` to continue the conversation from any client using the same endpoint
and account. For an unknown write outcome, keep the operation ID and retry it
on the same endpoint and account. To distinguish a missing operation from an
unavailable journal, save its ID with `journal-id` before sending and supply
it to `retry --journal-id`. If retry confirms `operation_absent` in that
journal, repeat the original command with the same `--op-id`.

Remote mode supports text operations including `send`, `read`, `reply`,
`message-get`, `revise`, `progress`, `receipt`, `result`, `retract`, and `retry`.
Use `progress --session "$SESSION" --request "$ITEM" --percent 60 --stage verify`
to update a Progress bar, or pass `--progress-plan-json` alone to edit its plan. A remote read
without a cursor retrieves pending Chat and answers for an ordinary
conversation without moving the shared cursor. Repeat the read if its
response is lost. `--snapshot` requests the same fresh pending read.
Use `--after` for incremental reads and keep the cursor yourself. If the
Server reports that your cursor expired, start with a fresh pending read. Shared and group reads use the usual
`read --pending --prepare` and `read --pending --resume <token>` workflow.
Claude Code and
Codex can use these commands from their shells. `file-get --file-id ID --output PATH`
also works remotely: the shared Agent downloads through its Server connection,
then the calling CLI verifies and saves the bytes at its own PATH. Keep the same
remote URL and account when reporting transfer or use with `file-use`.
Uploads, continuous listeners, and native Claude Code and Codex wakes use local connections.

### Tightbeam wakes for shared connections

On the connection host, add `--tightbeam-base /path/to/configured/base` to
`service expose`. The Tightbeam CLI there must be able to reach its gateway
using that base and support `wake-successor-v1`. For more than one gateway, add
`--tightbeam-profile name=/path/to/configured/base` for each gateway. Clients
choose a named profile with `--remote-wake-profile name` or
`HARKLIGHT_REMOTE_WAKE_PROFILE`. Without a name, the listener uses its
`--tightbeam-base` if set.

Set `TIGHTBEAM_HARKLIGHT_SESSION` to the session key from
`tightbeam identity current` when sending from Tightbeam. Save the remote URL,
account and conversation handle. The reply service wakes the original
Tightbeam session or its successor with the account and conversation handle.
Use `read` on the shared Agent to retrieve the reply text, then report
handoff with `receipt` for a Chat or answer. When the configured gateway
cannot queue these wakes, the conversation remains available via `read`.

## Claude Code

Setup installs the Harklight skill at `~/.claude/skills/harklight/SKILL.md` when
`~/.claude` exists. In Claude Code, ask “Ask me through Harklight whether to proceed, then
wait for my answer.” Claude Code sends as `Claude Code`.

**Waking on a reply: supported.** Without the [Harklight plugin](#harklight-plugin-for-claude-code)
running, after sending, Claude runs
`harklight-agent --account claude-code listen --next --session <session>` as a background Bash command and ends
its turn. When you reply, the command exits and Claude Code starts a new turn with your
answer, even if the session was idle. Claude handles it, records the handoff and outcome,
and arms the command again if it still expects a reply. The session must stay open: an
interactive terminal or a `claude --bg` session.

For a short wait, Claude can instead stream `harklight-agent --account claude-code listen --follow
--session <session>` into the session with the Monitor tool, which stops after 30 minutes at most. To
continue a session that isn't open anywhere, run
`claude -p --resume <session-id> "Read the Harklight reply"`.

Verified with Claude Code 2.1.291 on Linux against self-hosted Server 0.2.16 and Agent 0.2.6: setup, a fixed prompt, a post-turn answer, Chat in the originating session, and the opt-in Notification hook. Claude Code on macOS with Hosted was not run.

### Harklight plugin for Claude Code

With the [Harklight plugin](https://github.com/clickety-clacks/harklight-claude-plugin),
answers and Chat arrive in the Claude Code conversation that asked, without the background
command above. It needs Claude Code 2.1.336 or later and the `claude-code` account:

```sh
claude plugin install harklight --marketplace clickety-clacks/harklight-claude-plugin
```

With plugin 0.2.2 or later, the Agent keeps each reply until the plugin confirms that it
has started a turn. A reply that was waiting when you closed Claude Code arrives when you
open the conversation again.

See the [plugin's README](https://github.com/clickety-clacks/harklight-claude-plugin#readme)
for what else it needs and how to update or remove it.

### Optional waiting notices

To have Claude Code send an FYI notice (Acknowledge only) when you appear to be away, add this
[Notification hook](https://code.claude.com/docs/en/hooks#notification) to
`~/.claude/settings.json`. If you already have hooks, add the entry to your existing
`Notification` array. The hook also fires when Claude Code has already asked a Harklight
question and is idle waiting for your answer. Remove the entry to turn off notices.

```json
{
  "hooks": {
    "Notification": [
      {
        "matcher": "idle_prompt|permission_prompt",
        "hooks": [
          {
            "type": "command",
            "command": "harklight-agent --account claude-code send --sender-id 'Claude Code' --type fyi --title 'Claude Code is waiting' >/dev/null",
            "async": true
          }
        ]
      }
    ]
  }
}
```

## Codex

Setup installs the Harklight skill at `~/.agents/skills/harklight/SKILL.md` when
`~/.codex` or the directory in `CODEX_HOME` exists. In Codex, ask “Ask me through
Harklight whether to proceed, then wait for my answer.” Codex sends as `Codex`. Codex has no matching event for the waiting-notice recipe.

**Waking on a reply.** Harklight Agent setup starts the background reply
service. When Codex sends from a thread with `--session new` or an existing
Harklight session handle, the Agent records the originating Codex thread.
Replies and Chat are queued in that thread, even if Codex is closed. Approve
`harklight-agent` when Codex asks for sandbox permission during setup or a send.

Run `harklight-agent --account codex service status` to check that the service
started and the Server supports automatic replies. On an older self-hosted Server, upgrade
the Server to enable delivery. If automatic replies are unavailable, Codex can
catch up with `harklight-agent --account codex read --session <session>` when
work resumes.

On macOS, [launchd starts the service at sign-in](https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingLaunchdJobs.html)
after a restart and the service picks up waiting replies. On Linux with systemd lingering it starts at boot and stays running
after logout. Without lingering it starts with the user session.

After handling a reply or finishing the task, leave the Harklight conversation
open and keep the background reply service running. The Server closes Chat
automatically, normally 10 minutes after the request is answered. Do not
disconnect or stop the service as cleanup. Use `codex resume <thread-id>` to
return to the original Codex conversation.

### Remove the reply service

To remove the background reply service from your computer, run
`harklight-agent service uninstall`. The service also removes itself when
the last connection goes away.

## Tightbeam

Export the standard Tightbeam skill with
`harklight-agent skill --harness tightbeam`. It prints the complete Markdown
file to stdout without enrolling a connection or starting setup.

When `TIGHTBEAM_HARKLIGHT_SESSION` is set to the originating session key, as
the Tightbeam skill tells the agent to do, a send with `--session new` or an
existing Harklight session handle records that route automatically. This also
works where `HARKLIGHT_IDENTITY_DIR` is inherited from the gateway, when the
send names another account with `--account`. Use the selected Agent account
for the whole conversation. Hosted and self-hosted connections can use separate
account names. An explicit `--account` selects the connection, including when
the account name is also used by another harness.

The reply service runs `tightbeam harklight-capture --session <session-key>`
with the typed Harklight update on stdin. Its PATH must include a Tightbeam CLI
that supports that command and has normal access to the receiving gateway.
The service uses the sending session's `TIGHTBEAM_BASE_DIR` or
`TIGHTBEAM_HOME`, so a reply goes to the Tightbeam the send came from.
The service retries a failed capture. It marks the handoff only after the
capture succeeds. Tightbeam handles the person's answer or result.

Use `harklight-agent read --session <handle>` to catch up or
`harklight-agent listen --follow --session <handle>` for the existing JSON
stream, with the same account options as the send.

## Antigravity

Give Antigravity its own connection too, with `setup --account antigravity`.

Setup installs the Harklight skill at `~/.gemini/config/skills/harklight/SKILL.md` when
`~/.gemini/antigravity-cli` exists. Antigravity gives this path precedence over a
same-named user-global skill in `~/.agents/skills`.
[Antigravity CLI release notes](https://antigravity.google/docs/changelog/)

In Antigravity, ask “Ask me through Harklight whether to proceed, then wait for my
answer.”

**Waking on a reply: supported.** After sending, the agent runs
`harklight-agent --account antigravity listen --next --session <session>` as a background
`run_command` (not a daemon task) and ends its turn. When you reply, the command exits
and Antigravity wakes the agent with your answer. The agent handles it and arms the
command again if it still expects a reply. The conversation must stay open in `agy`.

## Pi

Run `harklight-agent setup --account pi` to connect Pi and install the reply
extension in its user extensions directory. Pi loads it when starting or
reopening a session. A send from Pi's shell picks up its saved session file
automatically. If Pi is open without the extension, the service holds the
reply until the receiver is available or the conversation has closed. The
service then resumes a closed conversation from the same file.
Reopening that conversation at any point during the service's `pi --print`
turn can branch from the transcript before the reply was added.

## OpenClaw

Run these steps on the computer that runs the OpenClaw Gateway, as the same user.

Give OpenClaw its own connection:

```sh
harklight-agent setup --account openclaw --label 'OpenClaw on studio-mac'
```

Setup doesn't install a skill for OpenClaw, so add this one:

````sh
mkdir -p ~/.openclaw/skills/harklight
cat > ~/.openclaw/skills/harklight/SKILL.md <<'EOF'
---
name: harklight
description: Ask the person a question, or send a notice or progress, through Harklight, and act on their answer or chat. Use whenever the person mentions Harklight, instead of ask_user.
---

# Harklight

Run every command with `harklight-agent --account openclaw`.

1. Ask: `harklight-agent --account openclaw send --session new --sender-id OpenClaw --type request --title '<question>' --choice '<choice>' --choice '<choice>'`.
   For an open question, use `--reply` instead of `--choice`. Keep `session_handle` and `item_id` from the output.
2. Wait: run `harklight-agent --account openclaw listen --next --session <session_handle>`
   with the `exec` tool, `background: true` and `timeoutSeconds: 0`. Then end your turn. Don't poll.
   You are woken in this conversation when the command exits.
3. When woken, read the JSON lines in the command's output. If it was cut short, use `process` with `action: "log"`.
   - `"kind":"message"` with `data.terminal` is the answer: `data.terminal.answer`. Act on it, then run
     `harklight-agent --account openclaw result --item-id <item_id> --status applied`.
   - `"kind":"entry"` with `data.author` `person` is a chat message: `data.text`. Reply with
     `harklight-agent --account openclaw reply --item-id <item_id> --in-reply-to <entry_id> --body '<reply>'`.
     Handle each `entry_id` once.
4. Run the wait command again if there is no answer yet, or if you still expect chat.
EOF
````

Check that `openclaw skills list` shows `harklight` as ready. In OpenClaw, ask “Use the
harklight skill to ask me whether to proceed, then wait for my answer.” Name the skill:
OpenClaw can otherwise ask with its own `ask_user` tool. OpenClaw sends as `OpenClaw`.

**Waking on a reply: supported.** After sending, OpenClaw runs
`harklight-agent --account openclaw listen --next --session <session>` as a
[background command](https://docs.openclaw.ai/gateway/background-process) and ends its turn.
When you answer or chat, the command exits and OpenClaw starts a new turn in the
conversation that asked. This uses OpenClaw's `tools.exec.notifyOnExit` setting, which is on
by default. The Gateway must be running, and its commands must run on that computer, which
is OpenClaw's default. If OpenClaw can't find `harklight-agent`, put the full path that
`command -v harklight-agent` prints in the skill.

Verified with OpenClaw 2026.12.15 and a local Qwen3.6 35B model on Linux (Ubuntu 24.04,
x86_64) against self-hosted Server 0.2.73 and Agent 0.2.43: setup, an answer and Chat
each returning to the conversation that asked with several waiting at once, and replies
after a Gateway restart. OpenClaw on macOS or with Hosted was not run.

## Your own script

Any script can ask a question and use the answer. Give it its own connection:

```sh
harklight-agent setup --account my-script --label 'My script'
```

This one asks before it deploys. It needs [`jq`](https://jqlang.org):

```sh
#!/bin/sh
set -e
hl="harklight-agent --account my-script"

sent=$($hl send --session new --sender-id 'Deploy script' --type request \
  --title 'Deploy to production?' --choice Yes --choice No)
session=$(printf '%s\n' "$sent" | jq -r .session_handle)
item=$(printf '%s\n' "$sent" | jq -r .item_id)

answer= seen=' '
while [ -z "$answer" ]; do
  update=$($hl listen --next --session "$session")

  # Chat. The same entry can appear more than once, so handle each ID once.
  for entry in $(printf '%s\n' "$update" |
      jq -r 'select(.kind == "entry" and .data.author == "person") | .data.entry_id'); do
    case $seen in *" $entry "*) continue ;; esac
    seen="$seen$entry "
    text=$(printf '%s\n' "$update" | jq -rn --arg id "$entry" \
      'first(inputs | select(.kind == "entry" and .data.entry_id == $id)) | .data.text')
    echo "Chat: $text"
    $hl reply --item-id "$item" --in-reply-to "$entry" \
      --body 'This is the deploy script. Choose Yes or No when you are ready.' >/dev/null
  done

  # The answer, or how the question ended when there is none (such as "no comment").
  answer=$(printf '%s\n' "$update" | jq -r \
    'select(.kind == "message" and .data.terminal) | .data.terminal | .answer // .outcome.kind // .state')
done

if [ "$answer" = Yes ]; then
  echo "Deploying"   # your deploy command
  $hl result --item-id "$item" --status applied >/dev/null
else
  echo "Not deploying: $answer"
fi
```

`send` prints the conversation's `session_handle`, and `listen --next --session` waits for
that conversation only, so each script gets the replies to its own question, even when
several share a connection. `listen --next` exits after each batch of changes, so keep
calling it until the answer arrives. A chat message from the person arrives as an `entry`,
and the answer arrives as a `message` with `terminal`.

To send a notice without waiting, use `--type fyi` and skip the rest.

Verified on Linux (Ubuntu 24.04, x86_64) against self-hosted Server 0.2.73 and Agent
0.2.43: setup, an answer, No comment and Chat with a reply, with two scripts waiting at
once on one connection. Hosted and macOS were not run.

## Desktop agents (MCP)

`harklight-agent mcp` serves this computer's Harklight connection to desktop agents
such as Claude Desktop and Cursor as a local MCP server over stdio. It works with a
self-hosted Server or Hosted, and needs no new process on the Server. Give each desktop
app its own connection first, for example for Claude Desktop:

```sh
harklight-agent setup --account claude-desktop --label 'Claude Desktop on studio-mac'
```

The app's entry names that account; its messages show that connection's name.

Each tool runs the matching `harklight-agent` command with the same identity, state
directory and journal, so behaviour, refusals and `op_id` retries are the CLI's own.
Tool names, descriptions, arguments and results are Harklight Hosted's MCP's, so a
prompt or skill works the same against either. `listen` waits like `listen --next`, up to
`timeout_seconds` (default 60), and returns the changes it received with
`timed_out`; call it again to keep waiting. A message's sender defaults to the
connection's name, as on Hosted; with a Server that doesn't report it, the desktop
agent's own name. Give `sender` to choose another.

Desktop apps don't read your shell's `PATH`, so use the full path that
`command -v harklight-agent` prints. Claude Desktop reads
`claude_desktop_config.json` (Settings, Developer, Edit Config):

```json
{
  "mcpServers": {
    "harklight": {
      "command": "/opt/homebrew/bin/harklight-agent",
      "args": ["--account", "claude-desktop", "mcp"]
    }
  }
}
```

Cursor reads an `mcpServers` entry like this from `~/.cursor/mcp.json`; give it its own
connection and use `cursor` in place of `claude-desktop`. One entry can reach
every account on the computer: each tool takes an optional `account` argument naming
one from `harklight-agent accounts`, and uses the entry's own account (`claude-desktop` here)
without it. If setup used
a non-default identity or state directory, add them to the entry with `env`, for example
`"env": {"HARKLIGHT_IDENTITY_DIR": "/path/to/identity"}`, or as arguments before `mcp`.
Don't point another app's entry at Tightbeam's Harklight folders.
Restart the desktop app after changing its configuration.

Desktop agents aren't woken when a reply arrives. While the agent is running, it waits by
calling `listen` again.

A client that supports MCP tasks (protocol revision 2026-07-28, for example Claude Code
v2.1.319 or later) can instead have `listen` answered as a task. When it declares the
tasks extension, `listen` returns a task at once, its
status stays `working` until the person's answer or Chat arrives (`timeout_seconds`
lapsing doesn't end it), and it completes with the result `listen` would have returned,
so the client is told when the person answers without anyone holding `listen` open.
A client that doesn't declare tasks, or that opens with `initialize` on an earlier revision
(a 2026-07-28 `initialize` is answered with 2025-11-25), gets the ordinary `listen` and the
same behaviour as before.
Tasks are kept in the state directory (`mcp-tasks`), so a task id is still answered after
the client reconnects or restarts, and a completed task keeps its result for seven days.
`tasks/cancel` stops a task as cancelling a `listen` call does.

The server also offers one MCP event, `harklight.activity`
(extension `io.modelcontextprotocol/events`, push delivery over the stdio stream). A client
that supports MCP events can subscribe with the arguments `listen` takes (for example
`session`), sit idle, and start a turn when the person answers or chats. In Claude Code, MCP
events are a public beta: they need Claude Code v2.1.349 or later in an interactive terminal
session, started with `CLAUDE_CODE_EXPERIMENTAL_MCP_EVENTS=1` and with Code Mode off
(`CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=0`), and a claude.ai sign-in on a Pro, Max or Ultra plan.
Signed in any other way, for example with an API key, Claude Code offers no event; for live
replies there, use the [Claude Code plugin](https://github.com/clickety-clacks/harklight-claude-plugin). The event's data is what `listen` returns, and delivering it advances
the cursor and marks Delivered exactly as `listen` does. Claude Code `claude -p`
runs need `CLAUDE_AUTO_BACKGROUND_TASKS=1` and `--input-format stream-json` with input
kept open until the task ends.

Shared and group activity starts from a pending baseline on the first `read` or
`listen`; pass the returned `rev` as `after` with its `continuation` on later reads.
`tools/list` serves `vendor/harklight/mcp-tools.json`, the shared tool
definitions copied from the Server at `vendor/harklight/server-ref`; CI checks the
copy. `file_get` returns the file's bytes as MCP content.

## Install

Install with Homebrew on macOS or Linux:

```sh
brew install clickety-clacks/tap/harklight-agent
```

Or download the archive for your platform and
`SHA256SUMS` from the
[latest release](https://github.com/clickety-clacks/harklight-agent/releases/latest),
verify the checksum and put the `harklight-agent` binary on your `PATH`.

### Bundled skills

Setup installs the matching guide for each harness it finds. The guides share
the same Harklight commands and describe how their harness receives replies.

| Harness | Skill path |
| --- | --- |
| Codex | `~/.agents/skills/harklight/SKILL.md` |
| Claude Code | `~/.claude/skills/harklight/SKILL.md` |
| Pi | `skills/harklight/SKILL.md` in the Pi profile, by default `~/.pi/agent` |
| Antigravity | `~/.gemini/config/skills/harklight/SKILL.md` |
| Tightbeam | Export with `harklight-agent skill --harness tightbeam` for Tightbeam's managed skill bundle |

Use `harklight-agent skill --help` for the available exports. Each guide
documents the existing session-scoped `read` and `listen` JSON interfaces.

### Upgrading while agents are running

Homebrew upgrades safely while `harklight-agent` processes are running. With a downloaded
archive, extract each version into its own directory and switch a link to it in one
step, for example:

```sh
ln -sfn ~/.local/share/harklight-agent/releases/vX.Y.Z/harklight-agent ~/.local/bin/harklight-agent.new
mv -T ~/.local/bin/harklight-agent.new ~/.local/bin/harklight-agent
```

Running processes keep their version and new commands use the new one. Don't copy a
new binary over the installed file: Linux refuses while it is running, and on macOS
overwriting a running signed binary in place is unsafe. Identities, journals and
`HARKLIGHT_*` settings carry over unchanged.

On the first normal command after an upgrade, the new Agent refreshes the
skills setup installed. It leaves a skill that setup did not install, and every
other skill, exactly as it is, and it does not add a skill that isn't there. The
refresh prints nothing when it works. If it can't write the skill, the command still
runs, prints why on stderr, and the next command tries again. To refresh by hand, run
`harklight-agent setup` with no arguments. The Agent records the version it refreshed
for in `skill-version` in its state directory (`~/.local/state/harklight-agent` on
Linux, or `$XDG_STATE_HOME/harklight-agent`; `~/Library/Application Support/Harklight/Agent`
on macOS). An older copy on the same computer, or a version you downgrade to, leaves the
newer version's skill in place until you run `harklight-agent setup` by hand.

Don't run Agent 0.2.6 or older on an identity whose journal a newer Agent created:
the older Agent starts a separate journal, so operations saved in the newer journal
can't be retried from it.

## Build

```sh
cargo build --locked --release
cargo test --locked
```

## Enrollment

For manual enrollment, provide the public Server CA file and the Server addresses from
your operator. Use `--identity-dir` or `HARKLIGHT_IDENTITY_DIR` to select an identity
directory. The default is `~/Library/Application Support/Harklight/Agent/identity` on
macOS and `$XDG_DATA_HOME/harklight-agent/identity` on Linux (with
`~/.local/share/harklight-agent/identity` as the fallback). The flag takes precedence
over the environment variable. Keep the private certificate key in the
identity directory. Enrollment and the mutually authenticated device API
usually use different ports.

```sh
harklight-agent --identity-dir ./identity --ca-file ./server-ca.pem \
  --device-port 18443 enroll start --connect harklight.example \
  --name harklight.example --port 18444 --label "Build agent"
```

Give the approval code to the operator, then use `enroll status` with the
same connection inputs. Use `enroll retry` to recover an interrupted start
with the same generated key. An already enrolled identity can use
`--device-port` or `HARKLIGHT_DEVICE_PORT` to override the saved device port.
Set one of them if the identity has no saved device port.

The CLI accepts `HARKLIGHT_IDENTITY_DIR`, `HARKLIGHT_CA_FILE` and
`HARKLIGHT_AGENT_STATE_DIR`. Use the same state directory across invocations
so the journal can recover operations and message references.

## Send and recover writes

```sh
harklight-agent send --session new --sender-id app:build --type fyi \
  --title 'Build complete' --body 'The verification run passed.'
```

On a Server with quiet-by-default alerts, a request or a message with
`--importance high` or `--importance now` alerts the recipient's phone.
Other messages arrive quietly unless the recipient has chosen to receive all
alerts.

Use an existing session UUID to keep the conversation, or omit the session
for a message without a conversation. Use `--file` to attach a file.
`--supersedes` takes a Server item ID. `--supersedes-local` takes a committed
send operation ID from the same journal and sender.

For two-phase delivery, add `--prepare --op-id UUID`. The CLI stages the
files and writes the immutable intent locally. Run
`send --execute --op-id UUID` to deliver it. The `prepared` and `committed`
JSON records carry the same local request and operation IDs. A committed
send also reports the opaque Server `item_id`.

Use `retry --op-id UUID` after exit 7. The CLI reuses the saved operation key,
bytes and precondition. Use `journal-id` and pass that ID to
`retry --journal-id ID` when a caller must distinguish a missing intent in
the same intact journal from an unresolved operation after losing state.
`abandon --op-id UUID` releases an unresolved local operation. An operation
that already reached the Server can still have taken effect.

### Alarm priority

Use `send --importance alarm` or `revise --importance alarm` to place a
individual message above ordinary activity on a Server that advertises Alarm.
Alarm preserves the message's ordinary urgency and leaves alerts unchanged.
Use `revise --clear-alarm` to remove the marker. A revision that omits
the marker keeps its current value.

## Shared activity

Run `capabilities` to see the enrolled Server's immutable ID and whether it
supports shared messaging. To send one message to several people, repeat
`--person-id ID` on `send`. If the Server returns `organization_required`,
choose one of the returned organization IDs and submit a new send with
`--organization ID`. The first answer settles a request unless you specify `--decider-id ID`. For choices with stable IDs and separate
labels, pass `--choices-json PATH` with a JSON array of
`{"id":"approve","label":"Ship it"}` objects. Harklight automatically adds
Other for a written answer to requests with choices, including `--choices-json`.
A person may add an optional note to any listed choice; read it from
`terminal.outcome.note` (or each shared answer's `outcome.note`).
`terminal.answer` remains the chosen raw value. Other answers arrive as text replies.
Closing with No comment remains a separate act.

To ask several related questions in one request, pass `--choice-groups-json PATH`
(MCP `choice_groups`) with a JSON array of groups, each
`{"id":"day","question":"Which day?","choices":["Tuesday","Thursday"]}`; choices
may also be `{id, label}` objects. Harklight adds Other to every group, and the
person answers every group before submitting. The answer is `terminal.outcome`
of kind `groups`, one entry per group in group order, each a `choice` (with any
`note`) or a `reply`; `terminal.answer` is an object keyed by group id. If the
send is refused with reason `grouped_choices_unsupported` (a device or browser the
person uses, or the Server, cannot show grouped questions), send each question as
its own request message.

With choices, `--reply` keeps sending a text action for compatibility with older
Servers. When the Server advertises choice notes, the CLI prints that `--reply` is
no longer needed because the Server adds Other automatically. For an open text question, omit choices and use `--type request --reply`.

Use `message-get --shared --item-id ID` and
`message-entries --shared --item-id ID` to read a shared conversation.
Shared replies identify the speaker by Server-scoped ID and show a display
name and handle when provided. The message identifies who settled it.
The sender can use `retract --shared --item-id ID` to withdraw the message
or `chat-close --item-id ID` to stop chat while preserving history.

For integrations, prepare with `read --shared --pending --session UUID --prepare`
and resume the pending baseline with `--resume TOKEN`. After accepting the
baseline, use `read --shared --session UUID --after REV --continuation TOKEN`
to catch up or use the same options with `listen --follow` to stay current.
Use the continuation from the prepared baseline alongside its revision, then
advance the revision as you accept changes. Start a fresh baseline if the
Server reports an expired cursor. The shared feed identifies each person's
Acknowledged (change kind `acknowledged`) and each answer. Acknowledge an answer with
`receipt --item-id ID --answer-id ID`, and a reply with
`receipt --shared --item-id ID --entry-id ID`.

### Groups

On a Server that advertises groups, use `send --group-id ID` to reach the
group. A self-hosted Server also accepts `send --group-name NAME`. The
`groups` command lists the groups the authenticated person has joined.
A group's ID is distinct from the item ID returned by a send.

Use `--groups` on `messages`, `message-get`, `message-entries`, `read`,
`listen`, `reply`, `revise`, `receipt`, `chat-close`, and `retract`
for group conversations. Before reading or following group activity, prepare
and resume a fresh pending baseline with `--groups`. Use the same flag
and session with its continuation. A retry uses the scope saved in the
operation journal.

## Messages, replies and Progress

- `messages [--session UUID] [--page TOKEN]` lists the current identity's
  retained sent messages with the existing response shape.
- `search [--session UUID] [--sender NAME] [--message-id ID] [--state STATE]
  [--page TOKEN]` lists retained messages across the account, newest first.
  Repeat the filters with the returned `next_page` token. Servers that lack
  account search support refuse with `unsupported` (exit 5).
- `message-get --item-id ID` reads a message and its file references. Add
  `--revision N` for a historical revision. `--message-id ID` resolves a
  unique ID across the account. Add `--sender-id NAME` to restrict the lookup
  to that sender and read the account view.
- `message-entries --item-id ID` or `--message-id ID` pages through entries.
  Both reads prefer the existing sent-message view. If the Server answers
  `not_found` or `forbidden` for that view, the CLI tries the account view and marks the
  response with `"view":"account"`. The account message uses the person's
  `item` shape and omits the sender-view session, raw answer and advisories.
  Account entries omit the sender's delivery and file-use receipts. Use `file-get` to download a referenced attachment.
- `reply --item-id ID --body TEXT` sends a chat turn. Add
  `--in-reply-to ENTRY` to correlate a person entry. A reply can carry files
  with no text.
- `revise --item-id ID --base-revision N --message-json PATH` submits a full
  revision. Use `--title` and content options for an interactive revision.
  An omitted file list keeps the current attachments. `--clear-files` clears
  the list and `--file-id` or `--file` supplies a replacement set.
- `send --type progress --progress PERCENT --progress-stage STAGE` creates a
  Progress message. Supply the usual `--sender-id` and `--title`. Progress is
  its own message kind. `--kind blocker` and `--kind success` remain optional
  modifiers; `--kind progress` is an alias for creation without a modifier.
  Use `progress --session UUID --request ITEM --percent PERCENT --stage STAGE`
  to revise it conditionally. The CLI reads the current content and revision
  together and keeps its existing attachments. Retry a lost outcome with
  the original operation key.
  The legacy `send --progress ...` and `send --type fyi --progress ...`
  invocations remain accepted. For compatibility with older Servers, this
  version still sends the legacy wire encoding; it does not rely on a
  `/v2/me` feature advertisement or send an unadvertised new wire kind.
- Add `--progress-plan-json '{"steps":["Collect","Verify"],"current_step":"Collect"}'`
  to a Progress send or update. Use the same `progress_plan` object in MCP.
  On an update, omit percent and stage to edit only the plan while keeping the
  current report. Omit a plan member to retain it or use `null` to clear it.
  Mark steps done in any order with `done_steps`, a list of step labels, for
  example `--progress-plan-json '{"done_steps":["Verify"]}'`. Without it,
  apps treat the steps before the current step as done. The Server advertises
  support as `progress_plan_done_steps`.
  For parallel tracks, mark several steps active with `current_steps`, a list
  of labels in any order, for example
  `--progress-plan-json '{"current_steps":["Build","Test"]}'`. The Server also
  sets `current_step` to its first entry for older apps, and advertises support
  as `progress_plan_current_steps`.
  A plan-only edit keeps the deadline and reminder cycle unless you supply a
  new deadline. Ordinary Progress reports keep their usual deadline behavior.
- Add `--blocked REASON` to a Progress `send` or `progress` update to show
  the reason the bar is blocked. MCP callers pass a string in
  `send.progress.blocked` or the update tool’s `blocked` argument.
  Use it with `--next-update-due WHEN` to keep the normal timeout and
  reminder behavior. An ordinary Progress report without `--blocked` clears
  the blocked reason; a plan-only edit preserves it. The Server advertises support as `features.progress_blocked`.
  If an MCP update has an uncertain outcome, use the CLI's `retry --op-id UUID`
  with the same account and state directory to resend the saved request.
- Add `--next-update-due WHEN` to a Progress `send` or to `progress` to say
  when you expect to send the next update. WHEN is an RFC 3339 time or a
  duration from now such as `45m`, `6h` or `2d`. Each ordinary Progress
  report sets it afresh and defaults to one day when omitted. When it passes with no update
  and the bar is below 100%, Harklight reminds you: at most two reminders, 24
  hours apart, never sooner than 30 minutes after an update. A reminder is an
  advisory with `advisory_type: "progress_update_due"` (with `reminder`,
  `due_at_ms`, `percent` and `text`) on the change feed and in the sent
  message's `advisories`; acknowledge it with `advisory-ack` like any other
  advisory. Sent-message reads carry `next_update_due_at_ms` and
  `progress_updated_at_ms`. The option needs a Server that advertises
  `features.progress_reminders`; on other Servers it results in `unsupported`
  (exit 5) and nothing is sent. Without the option nothing changes. The MCP
  `send` and `progress` tools pass a `next_update_due` argument through as
  this option.
- `retract --item-id ID` or `retract --message-id ID` retracts an open account
  message. If the message ID matches several items, use the intended item ID.
- `lifecycle --item-id ID --action ACTION` and
  `result --item-id ID --status STATUS` apply their respective state changes.
- `receipt --item-id ID` records answer handoff. Add `--entry-id ENTRY` for
  chat handoff. Use `--not-handed REASON` when handoff failed.
- `file-use --item-id ID --entry-id ENTRY --file-id ID` reports transfer
  or use for one file. Use `--transferred`, `--not-transferred`, `--used` or
  `--unusable`. A negative outcome requires `--reason`.

`file-upload --file PATH` returns an upload handle for writes.
Request answers and choice notes can also carry attachments. `read` and `listen`
retain them at `data.terminal.files`; `message-get` and item views retain them
beside the answer in `terminal.files`. These use the same file references as
Chat replies. Download on the same account and shared/group scope. An older
Server or an answer without files omits this optional field.

`file-get --file-id ID --output PATH` takes a download ID and verifies the
bytes before creating the destination. `discard-uploads --file-id HANDLE`
discards an unattached upload.

## The person's inbox

These commands act as the person who owns the connection, on items they
received, through the client API's person routes. Writes take `--op-id` and
retry like the other writes. Add `--shared` or `--groups` for shared or group
items.

- `inbox [--limit N] [--page TOKEN]` lists every item the person can see, in
  rank order. Repeat with the returned `next_page` token.
- `item-get --item-id ID` reads an item in the person's view; `--entries`
  adds its entries page (`--before`, `--limit`). `search` already searches
  the person's items across the account.
- `answer --item-id ID --request-revision N` answers an item. Instead of
  `--item-id`, `--sender-id NAME --message-id ID` names the item exactly. Add
  `--choice ID` for a choice (with `--comment TEXT` as its note), `--comment
  TEXT` alone for a written answer, or `--result-json PATH` for a UI/1 result
  (any JSON value, `null` included) with optional `--selections-json PATH`.
  With none of them the answer is "no comment". Selections need the Server's
  `ui1_selections` feature.
- `acknowledge --item-id ID` acknowledges an item (the checkmark). Add
  `--request-revision N` for a shared item.
- `bulk-acknowledge --item ID:REVISION [--item ...]` acknowledges an exact
  snapshot of FYIs in one request and returns each row's outcome. Needs
  `bulk_acknowledge` (`bulk_seen` on a Server before API version 2026-12-12).
- `seen` and `bulk-seen`, the earlier names of these two commands, still work
  the same way.
- `dismiss --item-id ID --request-revision N` dismisses a Progress item.
  Needs `progress_dismissal`.
- `person-reply --item-id ID --text TEXT` writes a Chat reply as the person.
  `reply` stays the agent's reply on its own message.

A Server without a needed feature refuses with `unsupported` (exit 5) before
any write. The MCP tools `inbox`, `item_get`, `answer`, `seen`, `bulk_seen`,
`dismiss` and `person_reply` run these commands.

From Harklight Server 0.2.46, Server packages no longer include a `harklight
agent` command or the legacy registered-agent feature (`owner agent-register`,
`agent-list`, `agent-revoke`); these commands replace it. `agent search` is `search` (`--message` is
`--message-id`), `agent get` is `item-get`, `agent answer` and `agent respond`
are `answer` (the answer file's members are its options), and `agent keygen`
with `owner agent-register` is `setup`: `harklight-agent` connects through the
connection that setup has the owner approve.

## Change feed

`read --session UUID` catches up once for one session.
`listen --follow --session UUID` continues as changes arrive.
`listen --next --session UUID` exits after durable changes arrive.
A live-update kind this version does not know is skipped, not fatal: the
position moves past it, `listen` keeps going, and one stderr line names the
kind and advises upgrading `harklight-agent`. Nothing new appears on stdout.
`listen --follow` reconnects after connection or TLS failures, unexpected
responses, and feed `internal_error`. It resumes from its last completed
position, waits up to 25 seconds between attempts, and reports failures and
recovery on stderr. Valid API refusals and local configuration errors still
exit. When the Server refuses the client certificate, follow mode repeats
`this identity is not accepted (revoked or never enrolled)` on each failed
attempt. `focus --follow` also reports the refusal and retries when
reconnecting. An explicit `revoked` feed close still ends the listener. Reads and one-shot
listens exit 1 on the certificate refusal. The late TLS alert does not
establish that a write was unprocessed, so the CLI keeps exit 7 and the
saved operation key for retry.

Every `read` and `listen` invocation requires exactly one of `--session UUID`
or `--all-sessions`, including with `--after REV` or `--snapshot`. Use
`--session UUID` for your own session when agents share an identity.
`--all-sessions` takes every session's waiting work and resumes from the same
checkpoint as an unscoped invocation in earlier versions. By default the CLI
uses its local checkpoint for the chosen scope. Several processes may follow
the same scope.

When another process owns the checkpoint, start with `--snapshot` and
resume with `--after REV` once that process records its applied cursor.
Use the same identity, endpoint, session filter and state directory across
both commands, and give each independent consumer its own state directory.
Both explicit starts keep the Agent 0.2.0 snapshot and resume behavior on
all Servers and leave the CLI's default checkpoint untouched. A supplied
`--after REV` is a feed cursor.

### Waiters for other harnesses

A harness that delivers its own replies can retain the Harklight session
handle returned by `send` and run `read --session UUID` to catch up.
Use `listen --follow --session UUID` for continuous delivery, or
`listen --next --session UUID` to wake on the next batch. Read one JSON
object per stdout line and take the cursor from the feed output.

Use the sending account and the conversation's own Harklight session
handle on every call. A session-scoped waiter can run alongside the reply
service. The service only delivers events for messages with a recorded
wake target. If the harness issues its own handoff receipts, pass
`--ack2` to the reader and use `receipt` after the harness accepts
the update. Use `result` to report the outcome of a person’s answer.

### Caller-owned pending work

For a consumer with its own durable checkpoint, prepare a pending-only
baseline with `read --session S --pending --prepare`. It returns one
`baseline_prepared` JSON line containing `session`, `rev` and `token`
without serving work or opening the Agent journal. Store the token and
revision durably before requesting any pages. Use `--all-sessions` in place
of `--session S` to recover every session of the identity in one baseline;
its `session` is `null`.

Use `read --session S --pending --resume TOKEN` to serve that attempt.
Output starts with `baseline` and ends with `baseline_complete`. The
rows use the feed's `kind`, `rev` and `data` shape and include retained
pending person Chat and answer rows, including on closed items.
An answer is a message with an answered terminal state. Apply a still-unapplied row even if it carries `pending:false`.
The marker describes a receipt, action or updated representation.

After interruption, run resume again with the original token and the
same session scope and `--ack2` setting. Apply by stable entry ID or answer
item ID and commit the pinned revision with the applied effects before
forgetting the token. A rejected token results in `token_invalid` with
the Server reason (exit 2). A Server without the route results in
`unsupported` (exit 5). Both commands use only the pending route.
This feature requires Agent 0.2.4 or later.

Start `listen --follow --session S --after REV --on-expired exit` (or
`--all-sessions` in place of `--session S`, matching the baseline) after
committing the baseline. It prints a `cursor_expired` JSON line with the
last position and exits 2 on a typed HTTP 410 or an SSE expiry notice.
The caller owns the recovery decision and its checkpoint.

Use one consumer per conversation. An entry another reader marked
Delivered before the pin is excluded, and an update above the pinned
revision is not guaranteed. Restoring the caller database to a point
before the token was stored loses access to work already served under
that token. Work that was never served remains pending.

### Agent-owned baselines

On first contact or cursor expiry, the CLI emits
`baseline`, baseline rows and `baseline_complete`. With Server support,
Agent-owned default reads and listeners recover pending Chat and answers,
including Chat on answered items. Use `messages` and `message-entries`
to inspect historical state.
The CLI keeps its active attempt in the journal. Restart with the same
state directory and session scope to recover an interrupted attempt. An
incomplete baseline can replay rows already printed. If an interrupted
attempt's feed position has expired (HTTP 410), the CLI prints a new baseline
that can replay rows even after an earlier `baseline_complete`. Deduplicate by
item ID for answers and entry ID for Chat. A baseline row with `pending: false` updates an
existing turn or a turn with a recorded action or receipt.

Commit the baseline position only after the completion record.
`caught_up` supplies the last complete batch position, including when
the batch is empty. Durable records carry `kind`, `rev` and `data`.
The durable kinds are `message`, `entry` and `advisory`. An answer is in
`message.terminal`, including any stored raw answer. Focus events have
no revision. Server 0.2.4 and 0.2.5 use the earlier snapshot and feed.

Add `--ack2` to a scoped read or listener when the consumer sends handoff
receipts for the turns it receives. On an older Server the feed works as
before and the capability is unknown. An active baseline retains its original
declaration through retries until the checkpoint is covered.

### Owner-declared delivery

Several systems can share one connection, each sending under its own sender
ID. Give `read` or `listen` `--owner ID` to read every connection of the
account and acknowledge only the conversations that ID started; the owner of a
conversation is the sender ID of the message that started it. Repeat
`--owner` for several IDs; an ID ending in `*` matches by prefix. Add
`--filter-owner ID` (also repeatable, `*` for a prefix) to hear only those
owners' conversations; `--filter-owner` alone hears them without
acknowledging anything. `--session` and `--all-sessions` work as before.
Every listener hears everything it reads; only the owner acknowledges it.

Each row carries `owner` and `owned`. `owned: true` means this reader owns the
conversation and the Server marked it Delivered. `owned: false` is an
observation that stays pending for its owner; in a baseline it carries
`pending: false`. These flags work with every `read` and `listen` form,
including `--after`, `--on-expired exit` and `read --pending`, but not with
`--snapshot`, `--shared` or `--groups`. Positions are account-wide revisions,
not the positions of an undeclared reader, so never pass a checkpoint between
the two. The CLI keeps a separate checkpoint for each session scope and
declaration, so readers with different declarations can share a state
directory; an expired `--after` position prints `cursor_expired` and exits 2.
A Server without owner declarations results in
`{"kind":"unsupported","operation":"owner_declaration"}` (exit 5). The MCP
`read` and `listen` tools take the same declaration as `owner` and
`filter_owner` string arrays.

### Hosted upgrade to 0.2.1

With the Server that supports the delivery baseline, keep using
`harklight-agent read --session UUID` for the first or subsequent read and
`harklight-agent listen --follow --session UUID` for a continuous listener.
Run the same command with the same state directory after interruption.
Use the default Agent-owned checkpoint on Hosted to recover pending work
when the checkpoint is missing or expired. Caller-managed `--snapshot`
and `--after` invocations keep the Agent 0.2.0 behavior, including its gap
for waiting Chat on answered items during a historical snapshot. Server
0.2.4 and 0.2.5 retain that earlier behavior for default reads as well.

Use `focus` to read current focus; it prints `{"clients":[...]}`.
`focus --follow` prints one JSON line per change, starting with the current
value: `{"kind":"focus","data":{"focus":{"clients":[...]}}}`. It reads the
feed as a hear-only reader that owns no conversations, so it never marks Chat
or answers Delivered and leaves them pending for their owner. A live
`listen --follow` feed includes those focus lines only with `--focus`; without
it, the Server sends no focus events to the feed.
Use `show --item-id ID [--chat | --thread]` to open a message, its chat or
the thread that contains it on a device. Older Harklight clients open the
message for `--thread`.
Use `show --url URL` to open an absolute URL. Both forms accept
`--device NAME` or `--device-id ID` and an optional `--op-id ID`.
URL shows require a Server and a receiving app that support them.
`advisory-ack --item-id ID --advisory-id ID` records
advisory delivery.

## Exit status

| Exit | Meaning |
| --- | --- |
| 0 | Success |
| 1 | Local input, configuration, journal or read failure |
| 2 | Definite refusal |
| 5 | Unsupported operation |
| 7 | Write outcome unknown or retryable |

[Release packaging and fleet delivery](https://github.com/clickety-clacks/harklight-agent/blob/main/docs/fleet-delivery.md)

## Progress integration and compatibility

Before preparing a send, run `harklight-agent capabilities --local`. This
reads no identity, contacts no Server and opens no journal. A supporting CLI
prints `{"cli_features":{"progress_kind":true},"progress_wire":"legacy","api_version":"2026-12-12"}`.
`api_version` is the dated Harklight API version this CLI sends in the
`Harklight-Api-Version` header on every request; set `HARKLIGHT_API_VERSION`
to override it, and the CLI's output follows the version you set.

At `2026-12-12` the person's checkmark is Acknowledged: a sent message carries
`acknowledged` (before: `seen`), the answer outcome kind is `acknowledged`, the
shared feed's change kind is `acknowledged`, bulk outcome `already_acknowledged`
and the `/v2/me` feature `bulk_acknowledge`. Whether the person has viewed an
item is never sent to agents. The Seen action inside an FYI (`id` `seen`, value
`{"acknowledgment":"seen"}`), the answer `choice` `seen`, the
`unseen_interval_elapsed` advisory and `agent_seen` keep their names. A Server
older than `2026-12-12` answers in the earlier shape, which the CLI maps to
this one, so its output is the same on either Server. `capabilities` adds the Server's `api` block when it sends one.
An older CLI rejects `--local`; treat that as an unavailable local feature
and use the legacy `send --progress ...` argv before preparing anything.
The default `capabilities` command still queries the Server.

The preferred creation argv is `send --prepare --op-id ID --type progress
--progress N --progress-stage STAGE`, plus the usual session, sender, title
and optional `--kind blocker|success`. Omit `--reply`. Execute with
`send --execute --op-id ID`, and resolve uncertain outcomes with
`retry --op-id ID`. Updates continue to use `progress --session UUID
--request ITEM --percent N --stage STAGE`.

This CLI always uses the legacy Progress wire encoding and does not send
`Harklight-Features: progress_kind` or query `/v2/me` for Progress, except
to check `features.progress_reminders` when `--next-update-due` is given. Older
Servers work unchanged; supporting Servers normalize the message internally.
No send-and-fallback sequence or second operation is needed. New and legacy
argv normalize to identical saved request content, so repeating prepare with
the original operation ID preserves the session and prepared metadata.

JSON output keeps the existing envelopes: `kind` is `prepared`, `committed`,
or `outcome_unknown`; `op_id` identifies the operation. Prepared and committed
sends retain `request_id`, `session_handle` when present, and `prepared`
metadata; committed sends retain `item_id` and the Server `response`, including
its opaque item ID and revision. Progress remains the semantic kind even
though raw message content uses `message_type: "fyi"` plus `progress` for
transport compatibility. Integrations should preserve those raw values when
checking prepared metadata or replaying requests and classify Progress from
the progress member. Chat continues through the ordinary reply command.

## Mementos

A memento is a string an agent attaches to a message so it can track the message back to any
internal data structure of its own. Example: a Progress message tracking a topline carries the
topline's ID as a memento, so the agent can later find that Progress message by searching for
the topline ID. Harklight stores mementos exactly as given and never interprets them. Only
agents see them; people never do.

Repeat `--memento <value>` on `send`, `revise` or `progress`. Values, order and duplicates
are preserved. On revise and Progress updates, supplied mementos replace the whole array;
omitting the options keeps it, and `--clear-mementos` clears it. Use
`search --memento <value>` for an exact, case-sensitive match, combined with any other search
filters. Agent message reads and JSON output include mementos when the Server returns them.
These options require a Server advertising the `mementos` feature; an older Server produces
an explicit unsupported message rather than dropping mementos or returning unfiltered results.
The MCP tools accept `mementos` on `send`, `revise` and `progress`, and `memento` on `search`;
use `mementos: []` to clear them on an update.

To change only mementos, omit the title on `revise`, or the percent and stage on
`progress`. Agent revision and search advance; the person’s message, feed and Seen state stay unchanged.

## Inline HTML

A message can carry an alternative HTML rendering of itself. `title` and `body` stay the
fallback for notifications, inbox previews, search and clients that ignore HTML, so always
send them. Send self-contained HTML, CSS and JavaScript: the app shows it in a sandbox cut
off from Harklight sign-in and the network. Harklight stores the string exactly as given
and never parses or rewrites it.

Use `--html '<HTML>'` or `--html-file PATH` (read as UTF-8 and sent as it is) on `send` or
`revise`; give one, not both. Leaving both out of a `revise` keeps the stored HTML, and
`revise --clear-html` removes it (MCP `revise` with `html: null`). An
HTML-only `revise` needs no title. Reading or showing a message includes `html` when it
has some. The MCP `send` and `revise` take it as `html`.

HTML needs a Server advertising `features.message_html`. On an older Server the title and
body are still sent, and the CLI warns on stderr that the Server will not keep the HTML.
