## Claude Code replies

Connect with `harklight-agent setup --account claude-code`.

Before waiting for a reply, check whether the Harklight plugin is running in this conversation:

```sh
test -S "/tmp/harklight-claude-$CLAUDE_CODE_SESSION_ID/channel.sock" && harklight-agent --account claude-code service status
```

- **It succeeds:** for messages you send with `--account claude-code`, end your turn after sending. The reply starts your next turn here. Do not start `listen`, and do not offer to install the plugin.
- **It fails:** start `listen --next` as a background command, as described below. Do not offer the plugin, and do not ask why it isn't running. The person may have declined it or turned it off.

If the person asks for replies without the background command, point them to https://github.com/clickety-clacks/harklight-claude-plugin.

Without the plugin running, after sending,
start `harklight-agent --account claude-code listen --next --session <handle>`
as a background Bash command in the originating Claude Code session. Keep the
session open and end the turn. When the command exits with a reply, Claude
Code starts a turn with its output. Handle the reply and rearm the command if
you still expect updates.

Use `harklight-agent --account claude-code read --session <handle>` to catch up
when that session resumes. For a bounded follow, use
`listen --follow --session <handle>` through the Monitor tool and stop when
the expected update arrives.
