# Harklight

Use Harklight to send a question, a decision with choices, a progress update
or a notice to the person. They can see it in the app or on the web.

Each harness uses its own enrolled connection. List connections with
`harklight-agent accounts`, and keep the selected `--account <name>` on every
Agent command for the same conversation, including the examples below. The
first connection is named `default`. With the MCP tools, pass the account name
as `account`.

The person connects an app through web sign-in. Setup prints or opens the link;
the person checks the connection name and chooses **Connect**. For a
self-hosted Server, add `--server https://harklight.example` to setup and
`--ca-file` if the Server uses its own certificate authority. Rerun the same
setup command to continue an interrupted sign-in. Setup proposes a connection
name for the app and computer. Supply `--label` when the person asks for a
particular name.

The `--sender-id` is the friendly name this agent chooses for itself. The
person sees it next to the verified connection label. Use `--session new` to
start a conversation and keep the returned `session_handle` for later sends
and reads in that conversation.
