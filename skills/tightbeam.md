## Tightbeam replies

Use this procedure for conversations migrated to the Agent CLI. Keep legacy
conversations on their existing command and receipt path until they are
transferred or complete. Tightbeam keeps its own authorization, custody and
decision records.

Set `ACCOUNT` to the enrolled Agent account selected for this conversation.
Pass it with `--account` on every command.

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

New conversations use an ordinary Tightbeam wake when the CLI and gateway
support keyed wakes. The wake contains the Harklight account, session handle,
item and typed update. If the asking session has retired, Tightbeam delivers
to its live successor. The successor needs the same Harklight connection on
its computer to reply.

Conversations that started with `tightbeam harklight-capture` keep using it.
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
