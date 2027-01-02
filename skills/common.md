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

## Files in answers and notes

A person's Request answer or choice note can include images and files. `read`,
`listen`, `message-get` and item views retain these references in `terminal.files`
beside the answer. Shared answer events carry them at `data.terminal.files`.
Each reference has the same `file_id`, name, size, digest and optional media type
as a Chat reply attachment. Download with `file-get --file-id ID --output PATH`
on the same account, adding `--shared` or `--groups` for that conversation.
Keep the answer's choice or written value and note together with its files.
Older Servers and answers without attachments omit `terminal.files`.

## Progress through a shared Agent

With `--remote URL --account NAME`, send a Progress message with `send --type progress`
and update it with `progress --session SESSION --request ITEM --percent 60 --stage verify`.
For a plan-only edit, omit percent and stage and pass `--progress-plan-json`.
If the outcome is unknown, keep the operation ID and use `retry --op-id ID` on the
same endpoint and account.

## Downloading attachments through a shared Agent

With `--remote URL --account NAME`, use `file-get --file-id ID --output PATH`
to download an attachment through that Agent's Server connection. PATH is on
this calling computer. The CLI verifies the received bytes before saving them.
Use the same remote URL and account with `file-use --item-id ID --entry-id ENTRY
--file-id ID --transferred --used` to report transfer and use. Report failures
with `--not-transferred` or `--unusable` and `--reason TEXT` as appropriate.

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

## Caller teams and people

Any caller can keep its own named address book on the Agent holding the login.
Select the sending connection with `--account`. On that computer, replace a map:

```sh
harklight-agent --account work team studio --set-json '{"organization_id":"org7","users":{"jo":"p17","lee":"p24"},"groups":{"marketing":"g9"}}'
```

Omit `--set-json` to read it. Maps belong to the enrolled Server and connection;
use separate map names for callers with different user keys. Editing is local;
lookup also works through `HARKLIGHT_REMOTE`. `capabilities` reports the connected
`person_id`; people can share that ID. `groups` lists joined groups with their
organization IDs. These commands also work remotely. A known group ID needs no
local roster. Harklight owns membership, opt-in, mute and leave.

```sh
harklight-agent --account work send --team studio --to group:marketing --session new --sender-id Launch --type request --title 'Ready to publish?' --reply
harklight-agent --account work send --team studio --to user:jo --to user:lee --session new --sender-id Launch --type request --title 'Which day?' --reply
```

Missing keys are returned without sending. Choose named people or one group.
Organization is optional for named people: the Server chooses the sole common
organization or returns `organization_required` with choices. Explicit `--organization`
overrides the map for named people when selecting from those choices. A group selects
its organization; organization alone is never an audience. Raw `--person-id`,
`--group-id`, `--group-name` and `--organization` remain available. Keep distinct
`--sender-id` values for distinct callers; `--display-name` supplies a friendly
sender alias and is also forwarded remotely.

Save endpoint, account, team, scope, `session_handle`, `item_id` and `op_id`.
An uncertain write must use `retry --op-id` on the same connection. Resolved IDs
are journaled: editing a map cannot redirect that retry. Remote wakes carry
only a reference including team and scope. Read the payload before acknowledging
Chat or an answer; a wake is not a receipt.

```sh
harklight-agent --account work read --team studio --groups --session "$S" --ack2 --pending --prepare
harklight-agent --account work read --team studio --groups --session "$S" --ack2 --pending --resume "$T"
harklight-agent --account work receipt --groups --item-id "$I" --entry-id "$ENTRY"
harklight-agent --account work reply --groups --item-id "$I" --body 'Friday it is.'
harklight-agent --account work revise --groups --item-id "$I" --base-revision 1 --title 'Publish Friday?'
```

Use `--shared` for named recipients and `--answer-id` for an answer receipt.
Prepare returns token T; after `baseline_complete`, continue with its `--after`
revision and `--continuation` in the same scope, restarting on expiry. Deduplicate
by Server, item and typed event ID. `read --team` and local automatic delivery
add `data.caller_user` only for uniquely mapped human speakers; raw IDs, speaker,
revision and content remain intact. Unknown speakers and system defaults have
no alias. First answer settles an ordinary request; `--decider-id` selects one
decider. Chat remains open. `reply --notify-person-id` narrows only the alert.
New members can see prior open Chat; leaving freezes history. Only the sender
can withdraw with `retract`.

## Inline HTML

Use inline HTML whenever a visual depiction communicates best: a table, a
comparison, a chart or diagram, or a laid-out report. Always keep `title`
and `body` meaningful: they stay the fallback for notifications, previews,
search and clients that do not render HTML.

Send self-contained HTML, CSS and JavaScript: the app shows it in a sandbox cut
off from Harklight sign-in and the network. Harklight stores the string exactly as given
and never parses or rewrites it.

Use `--html '<HTML>'` or `--html-file PATH` (read as UTF-8 and sent as it is) on `send` or
`revise`; give one, not both. Leaving both out of a `revise` keeps the stored HTML, and
`revise --clear-html` removes it (MCP `revise` with `html: null`). An
HTML-only `revise` needs no title. Reading or showing a message includes `html` when it
has some. The MCP `send` and `revise` take it as `html`.

HTML needs a Server advertising `features.message_html`. On an older Server the title and
body are still sent, and the CLI warns on stderr that the Server will not keep the HTML.

## Reading requests and answering through a shared Agent

Use `--remote URL --account NAME item-get --item-id ITEM` to read the current
request and its request revision. To submit the person's explicit choice, use
the same endpoint and account with `answer --item-id ITEM --request-revision REV
--choice CHOICE`. This answers for the connected person through the existing
Server connection. The direct command's comment, structured result and selections
file options also work; JSON files are read on the calling computer.

A failed answer leaves the request open. Never replace it with a retraction.
If the outcome is unknown, keep the operation ID and use `retry --op-id ID`
on the same endpoint and account.
