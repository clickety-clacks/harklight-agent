## Codex replies

If you are in Antigravity and loaded this skill from `~/.agents/skills`, run
`harklight-agent skill --harness antigravity` and follow its reply instructions.
If you are in Pi and loaded this shared skill, run
`harklight-agent setup --account pi` to install the Pi skill and reply extension.
Then run `harklight-agent skill --harness pi` and follow its reply instructions.

In Codex, run `harklight-agent setup --account codex` to connect and start the
reply service. Send from the originating Codex thread. The service queues
replies and Chat into that exact thread, including when Codex is closed. Let
the reply service deliver updates to the thread and end the turn while waiting.
Request sandbox approval if Codex asks during setup or send.

Run `harklight-agent --account codex service status` to check whether the
service and Server support delivery. Use
`harklight-agent --account codex read --session <handle>` to catch up when work
resumes and automatic delivery is unavailable. When the conversation is done,
run `harklight-agent --account codex session end --session <handle>`.
