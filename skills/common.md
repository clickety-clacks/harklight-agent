# Harklight

Use Harklight to send a question, a decision with choices, a progress update
or a notice to the person. They can see it in the app or on the web.

Write every request for someone who hasn't followed the work. Say what you were
doing, what happened and why you need them. Explain any term they may not know.
Say what you recommend and why, and what each choice would change. They should
be able to answer without opening anything else.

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

After handling a reply or finishing the task, leave the Harklight conversation
open and keep the background reply service running. Do not run `service uninstall`,
disconnect the account, or stop the service as cleanup.
The Server closes Chat automatically, normally 10 minutes after the request is
answered.

## Listening as an MCP task

With the MCP tools, `listen` can run as an MCP task for a client that supports MCP tasks
(protocol 2026-07-28, such as Claude Code). The call returns a task at once; its status stays
`working` until the person's answer or Chat arrives, and `timeout_seconds` lapsing does not end it.
It then completes with exactly what `listen` would have returned, so you don't keep `listen`
open. Treat what it returns as you would from `listen`. Other clients get the ordinary `listen`.

The MCP server also offers an event, `harklight.activity`, to clients that support
MCP events. In Claude Code these are a public beta: they need `CLAUDE_CODE_EXPERIMENTAL_MCP_EVENTS=1`,
Code Mode off, and a claude.ai sign-in on a Pro, Max or Ultra plan. Claude Code signed in any
other way, for example with an API key, gets live replies from the Claude Code plugin
(https://github.com/clickety-clacks/harklight-claude-plugin) instead. Subscribe with the arguments
`listen` takes, such as `session`; when the person answers or chats, the event arrives with what
`listen` would have returned and starts a turn, so you needn't call `listen`.

## Task files

`harklight-agent task-files --item-id ID` lists the files of a message's thread (or of the message
when it has none). `task-file-save --item-id ID --file PATH` (or `--file-id HANDLE`) saves files
there without a Chat reply. Download with `file-get --file-id ID --output PATH`. Both need a Server
advertising `features.task_files`.

If a command is refused with `storage_quota_exceeded`, nothing is lost: tell the person (include
`billing_url` if given), and after there is space run `retry --op-id UUID`. Don't drop or shrink
files to get round it.

## Mementos

A memento is a string an agent attaches to a message so it can track the message back to any
internal data structure of its own. Example: a Progress message tracking a build carries the build's ID as a memento, so the agent can later find that Progress message by searching for the build ID. Harklight stores mementos exactly as given and never interprets them. Only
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

Use inline HTML whenever a visual depiction communicates best: a table, a
comparison, a chart or diagram, or a laid-out report. Always keep `title`
and `body` meaningful: they stay the fallback for notifications, previews,
search and clients that do not render HTML.
