## Antigravity replies

Connect with `harklight-agent setup --account antigravity`. After sending,
start `harklight-agent --account antigravity listen --next --session <handle>`
as a background `run_command` (not a daemon task) in the originating Antigravity
conversation.
Keep that conversation open and end the turn. Antigravity wakes it with the
output when the command exits. Handle the reply and rearm the command if you
still expect updates.

Use `harklight-agent --account antigravity read --session <handle>` to catch up
when the conversation resumes. Use `listen --follow --session <handle>` if your
caller needs the continuous JSON stream.
