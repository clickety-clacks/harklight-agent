## What the person is looking at

Use `harklight-agent focus` when you need to know which Harklight screen or
message the person's devices last reported. Use `harklight-agent focus --follow`
for a JSON line whenever that focus changes.

When the person asks to see a message, run
`harklight-agent show --item-id <id>`. Add `--chat` to open its Chat, or
`--thread` to open the thread that contains it (older Harklight clients open
the message instead). In MCP, pass `chat` or `thread` to `show`.
Use `harklight-agent show --url <URL>` to open an absolute URL on the person's device.
In MCP, pass `url` to `show`.
To Show in a signed-in browser session, pass its exact `device_id` from
`harklight-agent focus` as `--device-id <id>`. For native devices, use
`--device-id <id>` or `--device <name>`, or omit the selector to use the most
recently active native device. The MCP tools are `focus` and `show`.
