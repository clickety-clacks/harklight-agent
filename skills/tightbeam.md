## Tightbeam replies

### Shared Agent

If the operator configured a shared Agent, use its URL with `--remote <url>`
or `HARKLIGHT_REMOTE`. Keep the same endpoint and account for every command
on that conversation, including retries. Use the configured wake profile
(`--remote-wake-profile <name>` or `HARKLIGHT_REMOTE_WAKE_PROFILE`) when
the operator supplied one. Check the connection host's names with
`harklight-agent accounts` in remote mode. Only use local setup when the
operator wants a separate login on this computer.

Send with `TIGHTBEAM_HARKLIGHT_SESSION` from `tightbeam identity current`
as below. A shared Agent wake gives the account and session handle. Retrieve
the update with `harklight-agent --account "$ACCOUNT" read --session "$SESSION" --ack2`
using the same remote endpoint, then send the exact handoff receipt for a
Chat or answer. The wake itself carries no reply text. For ordinary
conversations the read can be repeated if its response is lost. For shared
or group conversations, use the pending baseline and continuation from the
same remote Agent. If a wake is unavailable, the same read workflow works. Continue from a different trusted computer
using the same endpoint, account and handle.

Progress bars can be updated through the same shared Agent with
`progress --session "$SESSION" --request "$ITEM" --percent 60 --stage verify`,
or with `--progress-plan-json` for a plan-only edit. For an unknown outcome,
use `retry --op-id ID` on that endpoint and account.

### Account and session selection

Use this procedure for conversations sent through Harklight Agent.

If the person specified an Agent account, use it. Otherwise, before starting
a new conversation, run `tightbeam user-accounts --user <userId>`
for the person you want to reach, or `tightbeam user-accounts` to use your own
user's account. The JSON result names the `userId` and lists `accounts`. Use
the entry whose `service` is `harklight`. If several Harklight accounts are
listed, use the one marked `default: true`. If the list doesn't identify an
account to use, ask which one.

Set `ACCOUNT` to that entry's `account` value and pass it with `--account` on
every command for this conversation. Read the account name as given. The list
guides account selection. The connection must exist on the local Agent or on
the shared Agent selected by the operator.

The `default: true` flag selects that entry's account name. When a Tightbeam
session inherits a gateway Harklight identity, the literal `--account default`
uses that inherited connection and does not register automatic replies. For
automatic replies in that session, use a named standalone connection.

When you connect an account, give each person's connection its own name on
this computer, such as `alex` rather than `personal`. Run
`harklight-agent accounts` first. If the name is already there, choose another
unless you mean to reuse that same person's connection: setup with an existing
name succeeds without approval and uses the account already connected under it.
Clear the folders your session inherits from Tightbeam, or setup won't start
the reply service:

```sh
env -u HARKLIGHT_IDENTITY_DIR -u HARKLIGHT_AGENT_STATE_DIR \
  harklight-agent setup --account alex
```

To list a connected account for a user, use
`tightbeam user-account-add harklight <account> --user <userId>`. Add
`--default` to select it as that user's default, or omit `--user` to update
your own user's list. To remove a listing, use
`tightbeam user-account-remove harklight <account> --user <userId>`.

Run `tightbeam identity current` in your Tightbeam work directory and set
`TIGHTBEAM_HARKLIGHT_SESSION` to the `sessionKey` it prints on every `send`
and `retract`. Replies come back to the session that sent the message.
The service uses the session on a retraction to tell whether you closed your
own message. Without the session on a send, its replies don't wake you. Start
a new conversation from the Tightbeam session that owns the work:

```sh
TIGHTBEAM_HARKLIGHT_SESSION="<sessionKey>" \
  harklight-agent --account "$ACCOUNT" send --session new --sender-id "Tightbeam" \
  --type request --title "Proceed with the change?" --choice Proceed --choice Defer
```

Save the returned `session_handle` as `SESSION` and reuse it for sends and
reads in this conversation. Keep the selected account throughout. Use the
original operation ID to settle an uncertain send.

Use `--thread <UUID>` on sends about the same piece of work. Reuse that UUID
and sender ID for that work. Use a new UUID for separate work.

New conversations sent through a local Agent use an ordinary Tightbeam wake when the CLI and gateway
support keyed wakes. The wake contains the Harklight account, session handle,
item and typed update. If the asking session has retired, Tightbeam delivers
to its live successor. The successor needs the same Harklight connection on
its computer to reply.

The service posts the handoff receipt for eligible Chat and answers after
durable delivery. Handle the person's answer and report the result yourself.

Use the saved `item_id` as `ITEM` and the person's exact Chat `entry_id` as
`ENTRY` when replying to Chat:

```sh
harklight-agent --account "$ACCOUNT" reply --item-id "$ITEM" \
  --in-reply-to "$ENTRY" --body "Here is the requested detail."
```

For an answered request, report the actual outcome with
`applied`, `refused`, or `received` after checking the effect:

```sh
harklight-agent --account "$ACCOUNT" result --item-id "$ITEM" --status received
```

An Acknowledge from the person is its own event. For caller-owned delivery of
Chat, report the handoff with
`harklight-agent --account "$ACCOUNT" receipt --item-id "$ITEM" --entry-id "$ENTRY"`.
For an ordinary answered request, omit `--entry-id` to report handoff for the
answer.

Use the session-scoped stdio commands for catch-up when work resumes or for
conversations whose delivery your runtime owns:

```sh
harklight-agent --account "$ACCOUNT" read --session "$SESSION"
harklight-agent --account "$ACCOUNT" listen --follow --session "$SESSION"
```

For a service-routed conversation, let the service own delivery to Tightbeam.

### Caller-owned Teams addressing

For new team conversations, choose the interested users or group, defaulting to
the work owner, and call the Agent CLI directly with `--team` and `--to` as in
Caller teams and people. The Agent alone translates caller keys into Harklight recipients. Use `user-accounts` for connection
preferences. Save the team and scope alongside the remote endpoint, account
and conversation handles; use them when reading a reference-only wake.

Messages sent through Harklight Agent are not queued by Tightbeam when the Agent
is unavailable; report that failure to the caller. A Harklight answer does not
resolve a Tightbeam decision request. The request is resolved only when its ruling
is recorded through Tightbeam's decision commands by someone with authority to
rule, or on that person's explicit delegation. Retry an uncertain Agent operation
with its original operation ID, endpoint and account.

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
