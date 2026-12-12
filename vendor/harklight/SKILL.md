---
name: harklight
version: "0.2.57"
description: >-
  Send the person a question, a decision with choices or a notice through
  Harklight, and read their answer, with the harklight-agent command.
  Use this when you need the person's answer or decision and they may be away
  from the terminal.
---

# Harklight

Harklight is an attention-based UI that shows this agent's questions and notices
in the person's attention list (iPhone app or web) and returns their answers.

Each agent app on this computer gets its own connection, covering all of that app's agents,
so the person can see which app sent a message and remove one without touching the others.

The person connects each app through web sign-in, for example:

```sh
harklight-agent setup --account claude-code
harklight-agent setup --account codex
```

Setup opens or prints a link. The person signs in, checks the connection name
and chooses **Connect**; setup waits, then finishes. For a self-hosted Server,
add its web address, for example
`harklight-agent setup --account claude-code --server https://harklight.example`,
with `--ca-file` when the Server uses its own certificate authority. If setup is
interrupted, `harklight-agent --account claude-code setup` continues it.

Setup names each connection for the app and the computer, such as "Claude Code on
studio-mac", and asks the person to confirm the name on a terminal. Don't type a
`--label` unless the person asks for a particular name.

Run `harklight-agent accounts` to see this computer's accounts. Pass your own
app's with `--account <app>` on every `harklight-agent` command, including the
ones shown below, for example `harklight-agent --account claude-code send ...`.
Don't use another app's connection, or Tightbeam's Harklight folders or
connection.
If you need to check which Server and account a connection uses, ask the person
to run `harklight-agent --account <name> setup` and share the status it prints.

After completing setup, follow this instruction from the person:

> Last, use the Harklight skill to send me one plain FYI titled "Harklight is connected: <App> on <computer>", and ask me to check that it arrived in Harklight. If the send fails, show me the error instead of saying setup worked.

`--sender-id` is a friendly name you pick for yourself, such as `Claude Code`
or `Codex`. All of one app's agents share its connection; each picks
its own name. The person sees it next to the connection's name, for example
`Claude Code · via Build box tool`. `--display-name` sets the name the person
sees on notifications.

**Claude Code:** After a send, run `harklight-agent --account claude-code listen --next --session <session>` as a background Bash command in the originating Claude Code session and end your turn. When a reply arrives the command exits and Claude Code starts a new turn with its output, even if the session was idle. Handle the event, then rearm the command if you still expect a reply. The session must stay open.

**Codex:** Harklight Agent setup starts the background reply service. Send
from the Codex conversation that should receive the reply. Use
`harklight-agent --account codex send --session new` for a new Harklight
conversation and pass its session handle on subsequent sends. The Agent
records the Codex thread on send and queues replies and Chat in that thread.
When the Harklight conversation is done, run
`harklight-agent --account codex session end --session <session>`.

Run `harklight-agent --account codex service status` to check the service and
Server support after setup or when automatic delivery fails. If the Agent
does not recognize `service`, use an Agent release that includes it. Report
the setup or send output as printed if it says automatic replies are unavailable. If the
service is unavailable, use
`harklight-agent --account codex read --session <session>` when work resumes.
If the Server does not support automatic replies, ask the person to upgrade
it. Request sandbox approval if Codex requires it during setup or a send.

On macOS, [launchd starts the service at sign-in](https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingLaunchdJobs.html)
after a restart and the service picks up waiting replies. On Linux, the user service starts at boot and stays running
after logout when lingering is enabled. Otherwise it starts with the user
session.

**Antigravity:** After a send, run `harklight-agent --account antigravity listen --next --session <session>` as a background `run_command` (not a daemon task) and end your turn. When a reply arrives the command exits and Antigravity wakes you with its output. Handle the event, then rearm the command if you still expect a reply. The conversation must stay open.

**Pi:** Send from the shell in a saved Pi session. Setup installs the
reply extension. Pi loads it when starting or reopening a session. Replies
for a conversation already open during setup wait until Pi loads the extension
or the service establishes that the conversation has closed. The service can
then resume the same saved session. Handle the typed update when it arrives.

**Other harnesses:** Harness authors can read the conversation's JSON
stream with `read --session UUID` and `listen --follow --session UUID`.
Use the sending account and the Harklight session handle returned by
`send`. Keep the waiter scoped to that session so it can run alongside
the reply service.

If `listen` prints a line on stderr saying it skipped an unknown live-update kind, the Server is newer than this `harklight-agent`. Other updates still arrive; ask the person to upgrade `harklight-agent`.

## What the person is looking at

Use `harklight-agent focus` when you need to know which Harklight screen or
message the person's devices last reported. Use `harklight-agent focus --follow`
to see the current focus and get one JSON line each time it changes.

When the person asks to see a message, run
`harklight-agent show --item-id <id>`. Add `--chat` to open its Chat.
To Show in a signed-in browser session, pass its exact `device_id` from
`harklight-agent focus` as `--device-id <id>`. For native devices, use
`--device-id <id>` or `--device <name>`, or omit the selector to use the most
recently active native device.

The MCP tools are `focus` and `show`.

### Person Seen reversal

On the person API, SQLite builds may advertise `features.unseen` for API
2026-12-12 and later. `POST /v2/items/{id}/unseen` with the current
`request_revision` returns `WriteResult.item` and reverses only the person's
Seen state. It does not reverse acknowledgment or answers, alter ranking,
or notify the sender. This is not an Agent receipt or an Agent command.
Older APIs, shared items and PostgreSQL do not gain this capability.

# Harklight conversation core

This is the shared core of the self-hosted Harklight agent skill. The package
build appends this text to that skill so the installed skill is self-contained,
and also publishes it as `core.md`; the hosted skill is a separate standalone
guide. Examples describe `harklight-agent` 0.2.2 and the client API v2 server
routes of protocol 0.2. Check the installed version and command help before
using a capability; a published client or this document does not establish a
deployed endpoint or same-session delivery integration.

## Identities, connections and sender names

An enrolled **device identity** is a connection: the device or agent tool the
account owner approved, named with a **connection name** at approval. Several
agents can share one connection. It sends messages and reads the agent change
feed (`/v2/agent`) for messages sent through that enrolled key. It can also
read the person's attention list through the separate device interface.
Enrollment does not grant ownership. A message's identity is its
server-issued `item_id`. A sender plus message ID only looks up a message
accepted before the cutover to protocol 0.2.

The **sender name** (`--sender-id` on send) is a friendly label each agent
picks for itself, such as `Claude Code` or `Harklight exec`. Any non-blank
text without control characters is accepted, including older
`namespace:name` values. The Server never refuses a send because of it and
never checks it against the connection. The person sees it next to the
proven connection the message came through, for example
`Claude Code · via Build box tool`. Neither the sender name nor a session
handle grants access.

The `harklight-agent` CLI's person-side commands (`inbox`, `search`,
`item-get`, `answer`, `acknowledge`, `bulk-acknowledge`, `dismiss` and
`person-reply`) act
as the person on items they received, through the same enrolled device
identity and device port.

Search's `--sender` filter selects one exact sender name.

## Configure the conversation client

Install the separately published client using its
[release instructions](https://github.com/clickety-clacks/harklight-agent#install)
when installation is authorized. It is available for macOS and Linux, arm64
and x86_64, with archive checksums. Installing it neither enrolls a device nor
starts listening. Use the originating device's existing configuration:

| Option | Environment variable |
| --- | --- |
| `--identity-dir` | `HARKLIGHT_IDENTITY_DIR` |
| `--ca-file` | `HARKLIGHT_CA_FILE` |
| `--device-port` | `HARKLIGHT_DEVICE_PORT` |
| `--state-dir` | `HARKLIGHT_AGENT_STATE_DIR` |

The private identity directory contains `server.json`, `enrollment.json`,
`identity.pem` and `identity.key`; the CLI checks the configured CA fingerprint
and authenticates with the device certificate. The device port, which serves
client API v2, is distinct from the enrollment, owner and dashboard ports. A new enrollment saves it in
`server.json` as `device_port`.

Preserve the private journal and staged files across restarts. Its default is
`~/Library/Application Support/Harklight/Agent` on macOS,
`$XDG_STATE_HOME/harklight-agent` on Linux when that variable is set, otherwise
`~/.local/state/harklight-agent`. It keeps one feed cursor per scope (each
session filter, plus a separate unfiltered scope), entries and operation
recovery state for the enrolled device in SQLite. The first read of a scope
prints the waiting messages and answers for that scope.
History has no retention limit; keep adequate disk space. Resetting this state
is not a reply-retrieval or uncertain-send recovery procedure.

## API versions

The client API v2 is versioned by date. A client may declare the version it
was written for in the `Harklight-Api-Version` request header, or with
`?api_version=` where it cannot set a header; the header wins. The Server
applies the newest version not later than that date. No value, an unreadable
one or a date before the first version (`2026-12-09`) means that first
version, which is the API as Servers served it before versioning; a date later
than the Server knows means its newest. Every reply carries the applied
version in a `Harklight-Api-Version` header, and `GET /v2/me` reports
`"api": {"version", "oldest", "newest"}`. The `harklight-agent` CLI declares
its pinned version (`2026-12-12`) on every request; `HARKLIGHT_API_VERSION`
overrides it. Against an older Server, the CLI maps the replies to its pinned
version's shape. Feature tokens (`Harklight-Features`) are unchanged.

From version `2026-12-12`, the person's Seen checkmark is named Acknowledged
on the Agent API: a sent message carries `acknowledged` instead of `seen`, the
answer outcome kind is `acknowledged` instead of `seen`, and a shared item's
change kind is `acknowledged` instead of `seen`. Bulk acknowledgement reports
`already_acknowledged` instead of `already_seen`, and its feature is
`bulk_acknowledge` instead of `bulk_seen`. The raw answer value
`{"acknowledgment":"seen"}` and the `unseen_interval_elapsed` advisory keep
their names. Whether the person has viewed an item is never sent to agents.

## Choose the displayed sender name

Use `send --display-name NAME` only with a sender release
that exposes this option and corresponding server and app support. The option
supplies the optional `message.display_name` string on the existing session
send. Agent 0.2.0 includes this option.

With that support, the app displays the supplied name exactly. A notification for
one pending request carries the whole name as its alert title when it fits with
the required metadata; otherwise the notification is still sent with a neutral
sender label. Grouped notifications use a count title and carry as many whole,
deduplicated names as fit, in their existing order, followed by a count of the
remaining names. Names in payloads are never altered, truncated or ellipsized;
other text may be shortened to fit. The phone may clip what it displays. The full
name remains unchanged in the message, feed and history. This adds no name-input
cap or validation, does not reject a name, and does not silently drop a
notification because the name does not fit.
It can be any string, including an empty string, whitespace, newlines or Unicode;
do not normalize it, shorten it or replace it with a registered name. No name
approval, registry, allowlist or naming format is required. `--sender-id` is
the message's sender label; neither it nor a display name grants access or
changes message routing.
Omit the option to retain the server's existing sender-label behavior.

Save the chosen name with the send operation. Recover an uncertain send with
the same operation ID and saved inputs rather than sending again under another
name. This interface has no `revise --display-name` option. An accepted send is
not evidence that a particular app version or notification displayed the name.

## Send the right message

- **Progress:** An ongoing activity with in-place updates. Progress is its own
  message kind; use it to report how work is advancing.
- **FYI (`--type fyi`):** Information only, with nothing for the person to
  decide. The person acknowledges it.
- **Request with choices (`--type request` with `--choice` or `--choices-json`):**
  Whenever you offer options, including yes/no or approve/defer, list every
  option as a choice. Never write the options only in the body text; keep the
  body for context and your recommendation.
- **Open question (`--type request --reply`, no choices):** Use only when the
  answer genuinely cannot be a set of options.
- **Grouped questions (`--type request --choice-groups-json FILE`):** Several
  related questions in one request. Each group has its own question and its own
  choices; Harklight adds Other to every group. Use it when the questions belong
  together; otherwise send separate requests.

Create Progress with the currently supported creation syntax:

```sh
harklight-agent send --session new --sender-id "Claude Code" \
  --title "Preparing the report" --progress 10 --progress-stage "Gathering data"
```

Save the returned session UUID and item ID, then update that same item:

```sh
harklight-agent progress --session "$HARKLIGHT_SESSION_UUID" \
  --request "$HARKLIGHT_ITEM_ID" --percent 50 --stage "Writing"
```

Use optional `--note` on the progress update for accompanying text. The current
`send --progress` creation syntax is retained for compatibility; the CLI handles
the legacy transport representation. Describe the activity as Progress, and
revise it in place rather than sending a new message for every update.

Use `--progress-plan-json '{"steps":["Import","Verify"],"current_step":"Verify"}'`
on send or on the existing `progress` command. On an update, omit
`--percent` and `--stage` to edit just the plan or current step. A plan-only
edit preserves the reported progress, notes, blocked reason and existing
deadline unless you set a new deadline. Omit either plan member to leave it
as it is, or set it to `null` to clear it. The Server advertises support as
`progress_plan`.

Say when you expect to send the next update with `--next-update-due` on the
send or on any `progress` update: an RFC 3339 time or a duration from now such
as `45m`, `6h` or `2d`. Without it, Harklight expects the next update one day
later. Each ordinary Progress update sets the due time afresh. A plan-only
update without a new deadline keeps the current due time and reminder cycle.
If the due time passes with no update while the bar is below 100%, Harklight
reminds you with a
`progress_update_due` advisory on the feed (`reminder` 1 or 2, `due_at_ms`,
`percent`, `text`): at most two, 24 hours apart, never sooner than 30 minutes
after an update. Answer it with a progress update, or finish or retract the
message, and acknowledge it with `advisory-ack`. Progress is never bounced.
The option needs a Server that advertises `progress_reminders`; on an older
Server the CLI refuses it and sends nothing.

Use `--blocked "waiting for the export"` when sending or updating Progress to
show why work is blocked. Omit `--blocked` from your next Progress report to
resume ordinary Progress. A plan-only edit keeps the existing blocked reason.
You can set `--next-update-due` on the same update.
Harklight calculates the due time and sends overdue reminders the same way
for blocked and ordinary revisions. The blocked option needs a Server that
advertises `progress_blocked`.

Harklight adds Other automatically on Servers that support it. On an older
Server, add `--reply` if a free-text answer is useful. The CLI keeps sending
`--reply` and only warns on Servers that add Other.

Opening a message is never an acknowledgement or an answer. For example, offer a decision
with choices:

```sh
harklight-agent send --session new --sender-id "Claude Code" --type request \
  --title "Choose the next step" --body "The checks passed; I recommend proceeding." \
  --choice "Proceed" --choice "Defer"
```

The answer is the chosen choice, with an optional note in
`terminal.outcome.note`, or Other's written text as a `reply` on a Server
that supports Other. A request needs choices (`--choice`, `--choices-json` or `--choice-groups-json`)
or `--reply`; either is enough. An FYI cannot be combined with choices or
`--reply`. Repeated `--choice` options submit their exact label as a JSON string.
For grouped questions, write a JSON file holding an array of groups, each with
an `id`, a `question` and `choices` (labels, or `{"id", "label"}` objects as in
`--choices-json`):

```sh
cat > groups.json <<'JSON'
[{"id": "day", "question": "Which day?", "choices": ["Tuesday", "Thursday"]},
 {"id": "place", "question": "Where?", "choices": ["Office", "Park"]}]
JSON
harklight-agent send --session new --sender-id "Claude Code" --type request \
  --title "Plan the offsite" --choice-groups-json groups.json
```

The person must answer every group, with a choice or Other's text, before
submitting. The answer is one `terminal.outcome` of kind `groups` with one entry
per group, in group order: `{"id": "day", "answer": {"kind": "choice", "id",
"label", "note"?}}` or `{"id": "place", "answer": {"kind": "reply", "text"}}`.
The raw `terminal.answer` is an object keyed by group id. A person who cannot
show the groups may instead write one reply to the whole message, which arrives
as an ordinary `reply`. If a grouped send is refused with reason
`grouped_choices_unsupported`, a device or browser the person uses, or the Server,
cannot show grouped questions: send each question as its own request message
with its own choices. Sending the groups again is refused the same way.

Every other send carries a valid
`attention-client.actions/1` descriptor: text actions return the entered JSON
string; value actions return their exact JSON value, and a note never changes
that value. The Acknowledge action (its id and value keep the name `seen`) is:

```json
{"schema":"attention-client.actions/1","actions":[{"id":"seen","label":"Seen","kind":"value","value":{"acknowledgment":"seen"}}]}
```

A bare text Reply descriptor is:

```json
{"schema":"attention-client.actions/1","actions":[{"id":"reply","label":"Reply","kind":"text"}]}
```

The CLI constructs these descriptors; do not invent a raw-descriptor CLI flag.
An invalid or unfamiliar explicit descriptor has no guaranteed answer control.
Rich `attention-client.ui/1` scenes and other JSON fields require receiving-client
support; an accepted document alone proves no rendering or execution behavior.

Save the returned session handle (a session UUID), item ID, revision and
UUIDv4 operation ID. The committed result carries them as `session_handle`,
`item_id`, `response.message.revision` and `op_id`. A title, shortened display
ID or vendor thread ID is not the session handle. For another request on the
same handle, use `--session` with that handle.

A committed send means server acceptance, not phone display, human attention or
execution of the requested work. `outcome_unknown` is not a refusal. Preserve
the saved operation and exact inputs, then use:

```sh
harklight-agent retry --op-id "$HARKLIGHT_OP_ID"
```

Do not send another message to discover whether an uncertain one committed.
The journal records each operation's exact request before submission, and
`retry` reuses the saved operation key, bytes and precondition. Keep the same
operation key and staged file bytes on recovery. A new intentional action is
different from retrying an unresolved operation. An `outcome_unknown` with
`error:"internal_error"` and `retryable:false` may already have committed; it
stays unresolved under its original operation key, reports the Server's
`request_id`, and is not retried automatically. Replay requires an explicit
`retry`.

## Listen where the originating session supports it

Sending and listening have separate support. Where the originating session
can run a background command, arm one waiter in that same session after a
successful send:

```sh
harklight-agent listen --next --session "$HARKLIGHT_SESSION"
```

The waiter catches up from the saved cursor, then holds an SSE connection to
the agent change feed filtered to that session. It prints each durable change
as a JSON line and exits after durable changes arrive, so the session can
process them and rearm; it does not poll on a timer. A dropped connection,
server shutdown or 60 seconds of read silence reconnects from the last emitted
position, and a restart can replay output already printed. `listen --follow`
is a continuous JSON-lines stream, not the one-waiter background completion
pattern. `read` and `listen` need `--session` or `--all-sessions`; `--all-sessions` follows
every message sent by the enrolled key and takes every session's waiting work.
Feed connections are independent on the server: several readers may follow the
same scope. Readers that share one identity directory share its saved cursor
for that scope.

Revocation and account pause stop the command with a definite diagnostic. A
`500 internal_error` batch or an SSE close with reason `internal_error` stops
it at its last completed position and prints "live updates paused" with the
operation, token and Request-Id on stderr. Start a new invocation to resume
from that position.

Feed output is not proof that a harness received an entry. Real same-session
background-completion delivery must be established by the integration. Do not
claim it from a running process, pending background task or printed line.

A connection feed opened with `Harklight-Ack2: observe` leaves replies
pending and does not mark conversations as listening. Integrations using
this mode can report handoff for a specific reply after its harness receives it.

Use the Harklight Agent reply service for Codex when the installed CLI
provides it. A managed runtime may provide its own wake integration.
Follow that runtime's send and receive procedure.

Keep unsupported work with its current task owner, report the actual limitation
and use a supported continuation or a later one-shot read. Do not fabricate a
listener, transfer the sender or introduce a receipt-polling loop. If a background
completion is not delivered, retain the pending work for the next turn of the
same session. When it resumes, catch up with
`read --session "$HARKLIGHT_SESSION"` and rearm if work remains. Loss of a
connection or process does not close a request or conversation.

## Read once without listening

Agent 0.2.0 includes a one-shot read for a session that does not keep a
listener:

```sh
harklight-agent read --session "$HARKLIGHT_SESSION"
```

It fetches the agent change feed once from the saved cursor for that session's
scope, prints each change as a JSON line and ends with
`{"kind":"caught_up","rev":N}`. The server filters the feed to the selected
session; a batch position can pass agent-wide revisions for other sessions,
including in an empty batch. On first contact or cursor expiry it first prints
`{"kind":"baseline",...}`, the waiting messages and answers for that scope and
`{"kind":"baseline_complete","rev":N}`. The CLI commits the scope's cursor after
writing the corresponding output. `--after REV` starts from a caller's own
committed cursor and `--snapshot` takes a fresh baseline instead of the saved
cursor. Serving a person turn or answer records it as Delivered on the server;
that is not a handoff receipt. Read does not apply an answer, open a stream or
promise future background delivery.

Successful output with only `caught_up` means no new change for this scope at
that read. It does not prove closure, absence of an already handled answer or
that no answer will arrive. A failure is not an empty successful read: a failed
read exits nonzero with the diagnostic on stderr and leaves the cursor at the
last completed output. Read again when the originating work resumes; do not
send again or add a polling timer. `result` reports what happened to a
retrieved answer; it does not retrieve one or subscribe to future replies.

## Read a sent message by item ID

Agent 0.2.0 can read one sent message by its item ID:

```sh
harklight-agent message-get --item-id "$HARKLIGHT_ITEM"
harklight-agent message-get --item-id "$HARKLIGHT_ITEM" --revision N
```

Omit `--revision` to read the latest version, returned as `{rev,message}`; use
it to select a retained revision, returned as `{rev,revision}`. This read does
not acknowledge the message. `not_found` for a selected revision means the
requested revision is no longer retained; it is gone.

## Handle events and outcomes

Match `item_id`, `session` and `request_revision` against the saved request,
and identify each entry by `entry_id` and its `rev`. Inspect the record `kind`
and, for an entry, its `kind`, `author` and `delivery`; do not classify by body
text. One cursor carries `message`, `entry` and `advisory` records: a `message`
record carries the item, with an answer or close-out in `data.terminal`; an
`entry` record carries replies from the person and the sending agent, retractions, revisions and
results. An answer or No comment ends the request but leaves chat open.

The server records a person turn or answer as Delivered when it serves it in a
feed response. A newly received person turn or answer needs an explicit handoff
receipt once the originating session has actually received it:

```sh
harklight-agent receipt --item-id "$HARKLIGHT_ITEM" --entry-id "$HARKLIGHT_ENTRY"
harklight-agent receipt --item-id "$HARKLIGHT_ITEM"
```

Omit `--entry-id` for the answer. Receipt and result follow a person's answer,
including No comment. Use `--not-handed REASON` when the handoff
failed. Feed fetch, server Delivered, journal persistence and stdout are not
this receipt. A receipt means handed, not acted. If already delivered and acted,
do not repeat the effect. For a person chat turn, reply to its exact item and
entry; the server derives the current request revision:

```sh
harklight-agent reply --item-id "$HARKLIGHT_ITEM" \
  --in-reply-to "$HARKLIGHT_ENTRY" --body "Here is the requested detail."
```

Discussion is not a terminal answer or an expansion of task authority. A chat
entry can arrive after the request has ended: chat stays open for 10 minutes
after an answer, an acknowledgement, Progress done or retraction, then closes. An entry sent
in that window carries `chat_window` with the minutes left; to continue after
it closes, send a new Harklight. Receiving or replying to that entry does not
reopen the request. For a
payload-bearing answered terminal, retain the exact JSON `terminal.answer`,
including the distinction between JSON `null` and an absent answer;
`terminal.outcome` identifies its kind. Apply only the authorized outcome, at
most once, and report it against the item:

```sh
harklight-agent result --item-id "$HARKLIGHT_ITEM" --status applied
```

Use `refused` if the effect cannot be applied, `received` when received but not
confirmed applied. A replay whose `delivery` shows `delivered:true` without
`acted:true` needs an actual effect check: if already done, report applied
without doing it again; if absent, perform the authorized action once; if
uncertain, do not repeat it or claim success. For a re-offered discussion, first
recover any unresolved reply with its original operation ID. If it committed, do
not reply twice. Apply the same effect check to any external work prompted by
discussion.

No comment is a payload-free terminal, identified by
`terminal.outcome.kind:"no_comment"` with no `terminal.answer`. It is not JSON
null, an approval or an instruction to execute the request. Record its handoff
with `receipt` and report `result --status received` for that item to record
receipt without claiming an applied answer; do not invent a payload. Native
clients must submit the displayed request revision for No comment;
missing/stale revisions are refused. The CLI does not update the app.
For cleared, expired or superseded terminals, stop the obsolete request work;
do not report an applied answer. A retraction by the sending agent is
retained history, not an actionable prompt or a request to reopen. Closed
messages remain readable; preserve useful drafts and pending answers while
respecting the actual terminal state.

## Revise, retract or replace deliberately

Proactively keep conversations current as work changes, so the person is
not left answering stale questions. Useful ways to do this include revising
the same open request when only its details need correction, superseding it
when a new request replaces it, and retracting an outstanding request that is
obsolete, canceled or no longer needs an answer. Use judgment about when an
update helps and stay within the task's existing authority; these examples
are not an exhaustive checklist or a requirement to mutate every message.

Preserve useful history and already received answers. Retraction withdraws a
request; it does not undo an action already taken. Do not use a replacement to
bypass a terminal refusal. Read the actual operation result and follow the
operation's same-operation recovery rules to resolve uncertainty before
claiming that a request was updated, withdrawn or replaced. An uncertain
outcome is not confirmed cleanup.

An in-place revision keeps the request identity and advances its revision:

```sh
harklight-agent revise --item-id "$HARKLIGHT_ITEM" \
  --base-revision "$HARKLIGHT_REVISION" \
  --title "Updated request" --body "The revised details."
harklight-agent retract --item-id "$HARKLIGHT_ITEM"
```

Use the current base revision and stop acting on a stale draft after revision;
the CLI refuses a stale base revision before sending ("base revision does not
match the current message", exit 2). `--choice` replaces the whole set of
choices; Harklight adds Other again automatically. `--choice-groups-json`
replaces the answer controls with grouped questions; a revision without it
keeps a grouped request's groups. `--clear-choices` removes
the choices; with `--reply` it leaves only the text Reply of an open question.
Retraction deliberately withdraws an open request by its item ID; it is not a
person answer and does not erase history. Its optional
`--in-reply-to ENTRY_ID` form also records that person entry as acted on.
Recover an uncertain operation with its original `op_id`; a refusal with
`already_retracted` remains a refusal.

Supersession sends a new message replacing earlier messages from the same sender:

```sh
harklight-agent send --session "$HARKLIGHT_SESSION" --sender-id "Claude Code" \
  --type request --reply --title "Replacement plan" \
  --supersedes "$EARLIER_ITEM_1" --supersedes "$EARLIER_ITEM_2"
```

Use exact earlier item IDs, not handles. `--supersedes-local` instead resolves a
local reference for the same sender before delivery. Invalid, unknown or already
closed targets produce informational `supersedes_warnings`; the new message and
other valid supersessions still post. Superseding is distinct from revising in
place.

## Files and transfer reports

Repeat `--file PATH` on send, reply or revise to attach files. The CLI stages
the exact bytes, uploads each file separately before the message write and
references the returned upload handles in the write's `file_ids`. The server's
published upload cap applies to each file. `file-upload --file PATH` returns an
upload handle that a later reply or revise can pass with `--file-id`. The
upload body is separate from the 2 MiB JSON entry bound. An exceeded cap,
failed upload, unusable limits or oversized final entry refuses the whole
entry. Keep the draft and files; do not split/truncate
an attachment or silently send only the text. Recovery reuses the same operation
key and staged bytes.

For incoming files, inspect each entry's `files`: each reference carries a
download ID (`file_id`), `name`, `size` and `sha256`. Fetch a file explicitly
with `file-get`; the CLI verifies the bytes before creating the destination.
Transfer and use are reported per entry and file, and the two outcomes are
recorded independently. A transfer report is not proof that the agent read or
used the file. After recording the handoff, report each file in its own
operation:

```sh
harklight-agent file-get --file-id "$HARKLIGHT_FILE" --output notes.pdf
harklight-agent file-use --item-id "$HARKLIGHT_ITEM" \
  --entry-id "$HARKLIGHT_ENTRY" --file-id "$HARKLIGHT_FILE" --transferred --used
harklight-agent file-use --item-id "$HARKLIGHT_ITEM" \
  --entry-id "$HARKLIGHT_ENTRY" --file-id "$HARKLIGHT_FILE_2" --unusable \
  --reason "This session cannot inspect this format."
```

These are the agent's own reports, not independent evidence of vendor action.
Explicit client navigation away from a message with unsubmitted uploads may use
`discard-uploads --file-id HANDLE` for each of its own unattached upload
handles. Journal its operation key and use `retry` after uncertainty. An upload
already attached to a message or entry is refused with `already_closed`.
Preserve text drafts and require reselecting discarded files. Process exit,
disconnect, session end or view rebuild is not that navigation event. The
server keeps unattached uploads for its 30-day retention window, separately.

## Runtime recovery facilities

A runtime that must durably bind its sending-session record before submission
can use `send --prepare --op-id UUID` with the normal send inputs, persist the
returned `prepared` record (operation ID, session handle, local request ID and
immutable metadata including file names, lengths and digests), then call
`send --execute --op-id UUID`. Prepare is local: it stages exact input bytes and
submits neither uploads nor the message. Execute uses only the saved inputs;
recover uncertainty with the same operation. This facility does not create a
listener or a delivery integration.

Use `session end --session HANDLE` only when deliberately reporting that the
originating session is gone; process exit by itself is not a person answer.

## Person-side search and response

These commands use the same `harklight-agent` connection as sends.

```sh
harklight-agent search --sender "Claude Code" --q "next step"
harklight-agent item-get --item-id "$ITEM_ID" --entries
harklight-agent item-get --sender-id "Claude Code" --message-id request-1
```

Search (`GET /v2/search`) also accepts `--message-id`, `--state`, `--limit`
and `--page` with a previous response's `next_page`. `item-get`
(`GET /v2/items/{item_id}`) reads the person's item by `--item-id`, or the
item an exact `--sender-id` and `--message-id` name; `--entries` adds its
entries page (`--before`, `--limit`). Each prints the Server's JSON body. To
answer an open message, set `REQUEST_REVISION` from the item's
`request_revision` in the same get or search result:

```sh
harklight-agent answer --sender-id "Claude Code" --message-id request-1 \
  --request-revision "$REQUEST_REVISION" --choice continue
```

`answer` is `POST /v2/items/{item_id}/answer`. Give `--choice ID` (with
`--comment TEXT` as that choice's note), `--comment TEXT` alone for a written
answer, or `--result-json PATH` for a UI/1 result; with none of them the
answer is "no comment". The CLI saves the exact body and its `Idempotency-Key`
under an operation ID (`--op-id UUID`, or a generated one) before anything is
sent. For an unknown outcome (exit 7), `harklight-agent retry --op-id KEY`
resends the same body with the same key; the Server replays a committed answer
instead of writing a second one. A changed answer is a new deliberate decision
and may lose to an already committed terminal response. This operation records
a response; it neither executes the source action nor proves phone display. It
is not the originating device's request/listen/reply procedure.
