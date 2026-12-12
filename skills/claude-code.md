## Claude Code replies

Connect with `harklight-agent setup --account claude-code`. After sending,
start `harklight-agent --account claude-code listen --next --session <handle>`
as a background Bash command in the originating Claude Code session. Keep the
session open and end the turn. When the command exits with a reply, Claude
Code starts a turn with its output. Handle the reply and rearm the command if
you still expect updates.

Use `harklight-agent --account claude-code read --session <handle>` to catch up
when that session resumes. For a bounded follow, use
`listen --follow --session <handle>` through the Monitor tool and stop when
the expected update arrives.
