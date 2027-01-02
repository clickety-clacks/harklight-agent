# Release notes

## 0.2.64

- Shared Agent clients can read requests with `item-get` and submit the person's
  explicit choice with `answer` for the connected person, including comments,
  structured results and selections. Existing revision and operation retry
  behavior is preserved. A failed answer leaves the request open and must not
  be replaced with a retraction.

**Listening status compatibility:** Harklight Server 0.2.109 or later with
Harklight Agent 0.2.62 or later. Agent 0.2.63 and later recheck the Server capabilities
on feed reconnect, so upgrades and rollbacks take effect without a service restart.

## 0.2.63

- The reply service rechecks listening-declaration support when its feed
  reconnects, so Server upgrades and rollbacks take effect without restarting
  the service. Older Servers continue to use the existing GET observation.

**Listening status compatibility:** Harklight Server 0.2.109 or later with
Harklight Agent 0.2.62 or later. Agent 0.2.63 rechecks the Server capabilities
on feed reconnect, so upgrades and rollbacks take effect without a service restart.

## 0.2.62

- Conversations handled by the background reply service now show Chat as
  listening on supporting Harklight Servers. Conversations without a reply
  destination still show not listening. Replies stay pending until handed to
  their destination, and older Servers keep their existing behavior.
- Skills and MCP definitions remain from Server 0.2.108.

## 0.2.61

- The printed skills and the MCP `html` field descriptions tell agents to use
  inline HTML whenever a visual depiction communicates best, such as a table,
  a comparison, a chart or diagram, or a laid-out report, and to keep `title`
  and `body` meaningful as the fallback.
- Skills and MCP definitions are from Server 0.2.108.

## 0.2.60

0.2.59 was prepared but not published; its changes ship here.

- The README, command help and printed skills are reworded for people setting
  up Harklight for the first time. The memento example uses a build ID, setup
  examples use placeholder computer names, and notes about earlier migrations
  and internal tooling are gone. Build steps for contributors moved to
  CONTRIBUTING.md. Commands and behaviour are unchanged.
- Each release's customer-facing text is checked by an independent reader
  before publication.
- The README's new-account setup example uses the default Server.
- Skills and MCP definitions are from Server 0.2.106.

## 0.2.58

- `progress` works through a shared Agent (`--remote`), including percent and
  stage reports, plan-only edits and retrying an unknown outcome with `retry --op-id`.
- Skills and MCP definitions are from Server 0.2.104 (unchanged since 0.2.103).

## 0.2.57

- `send` and `revise` take `--html` or `--html-file` (and the MCP tools `html`) to
  attach an inline HTML rendering of a message. Leaving it out of a `revise`
  keeps the stored HTML; `revise --clear-html` (or MCP `html: null`) removes
  it. Reads show `html` when present. On a Server without
  `features.message_html` the title and body are still sent, with a warning
  that the HTML will not be kept. Both work through a shared Agent.
- `listen`, `message-get` and item views show files a person attached to a
  Request answer or note, in `terminal.files`, like files on Chat replies.
- `file-get` and `file-use` work through a shared Agent (`--remote`), so an
  agent on any computer can download a file a person sent and report its use.
- Skills and MCP definitions are from Server 0.2.103.

## 0.2.56

- `--progress-plan-json` and the MCP `progress_plan` accept `current_steps`, a list
  of the steps active now in any order, so parallel tracks can each show as
  active. The Server keeps `current_step` as its first entry for older apps.
  Support is advertised as `progress_plan_current_steps`.

## 0.2.55

- With version 0.2.2 or later of the Harklight plugin for Claude Code, a reply
  stays pending until the plugin confirms that it has started a turn in the
  conversation that asked. A reply that was still waiting when Claude Code
  closed, or that Claude Code refused, is offered again when the conversation
  is next open, and still starts one turn. Earlier versions of the plugin are
  offered each reply once, as before, except that an offer that could not be
  written is now made again.

**Compatibility.** Protocol 0.2 is unchanged. Plugin 0.2.1 and earlier, and
Agents 0.2.54 and earlier with plugin 0.2.2, keep offer-once delivery.

## 0.2.54

- A caller can keep its own named address book ("team") on the Agent holding
  the login: `harklight-agent team <name> --set-json '{...}'` maps the caller's
  own keys to Harklight people (`users`) and groups (`groups`), with an optional
  `organization_id`; omit `--set-json` to read it. `send --team <name> --to
  user:<key>` (repeatable) or `--to group:<key>` sends one shared message to
  named people or a group. Missing keys are reported without sending. Raw
  `--person-id`, `--group-id`, `--group-name` and `--organization` still work.
- `read --team <name>` and local automatic delivery add `data.caller_user` to
  Chat and answers from a uniquely mapped person, keeping raw IDs intact.
- `capabilities` reports the connected `person_id`; `groups` lists joined
  groups with their organization IDs.
- The same commands work over a shared Agent connection (`HARKLIGHT_REMOTE`);
  map edits stay on the connection host. Remote wake references carry the
  originating message's team and read scope. A positive receipt after a remote
  shared read records delivery and handoff together.
- Resolved IDs are journaled, so editing a map cannot redirect a retry.

**Compatibility.** Protocol 0.2 is unchanged. Commands without `--team` behave
as in 0.2.53.

## 0.2.53

- One computer can share its Harklight connection with trusted computers on a
  private network. `harklight-agent service expose [--listen ADDR:PORT]` on the
  connection host serves the Agent's text operations (`send`, `read`, `reply`,
  `message-get`, `receipt`, `result`, `retract`, `retry`, `accounts`) to clients
  that set `HARKLIGHT_REMOTE` or pass `--remote <url>`; `--local` keeps a
  client's own login. Remote reads can be repeated after a lost response, and
  uncertain writes use the existing operation journal on the host.
- With `--tightbeam-base` (or `--tightbeam-profile name=base`), the host's reply
  service wakes the original Tightbeam session, or its successor, with the
  account and conversation handle; the client then reads the reply from the
  shared Agent and reports handoff.
- The vendored Server guidance now comes from Server 0.2.96, whose skill
  describes the plan step saved on each Progress report.

**Compatibility.** Protocol 0.2 is unchanged. Commands without `--remote` or
`HARKLIGHT_REMOTE` behave as in 0.2.52. File transfers, continuous listeners
and native Claude Code and Codex wakes use local connections.

## 0.2.52

- When a send carries no thread and the Server assigns one, `send` output and
  the MCP `send` result show it as `thread`, with a `thread_reminder` such as
  `auto-assigned; pass --thread <id> on follow-ups about this topic` (MCP says
  `pass thread <id>`). A send that passes a thread is unchanged. Requires a
  Server that assigns threads; with an earlier Server the output is as before.
- The README and the shipped skill now say what Claude Code needs for the
  `harklight.activity` MCP event: it is a public beta in Claude Code, needing
  `CLAUDE_CODE_EXPERIMENTAL_MCP_EVENTS=1`, Code Mode off, and a claude.ai sign-in
  on a Pro, Max or Ultra plan. Claude Code signed in with an API key or another
  plan offers no event; the Claude Code plugin brings live replies there.
- The vendored Server guidance and MCP tool definitions now come from Server
  0.2.95, whose skill explains the thread returned for a send without one.

**Compatibility.** Protocol 0.2 is unchanged. The returned thread needs Server
0.2.95; the other Agent commands remain compatible as in 0.2.51.

## 0.2.51

- `show --item-id ID --thread` and MCP `show.thread` open the thread that
  contains the message on the person's device. Older Harklight clients open
  the message. Requires Server 0.2.94 or later.
- In Tightbeam, replies to new Harklight conversations are delivered as keyed
  Tightbeam wakes when the sending Tightbeam advertises them. Existing
  conversations keep their recorded delivery method. A delivery retry reuses
  the same key, and an event that cannot be delivered gets no Server handoff
  receipt.
- The Tightbeam skill explains how to choose a Harklight account from
  `tightbeam user-accounts`: the recipient's or caller's list, the listed
  default when there is a choice, and the same account for the whole
  conversation.
- The vendored Server guidance and MCP tool definitions now come from Server
  0.2.94.

**Compatibility.** Protocol 0.2 is unchanged. Thread shows need Server 0.2.94;
the other Agent commands remain compatible with Server 0.2.85.

## 0.2.50

- `send --ask <text>` and MCP `send.ask` carry the user's request that led to
  the message. Write the user's ask in a few plain words so the person can
  see what request led to the message.
- `revise --ask <text>` and MCP `revise.ask` replace it. Omission keeps it;
  Progress updates, answers and close keep it too. A superseding message keeps
  its own ask or inherits its predecessor's ask. Requires Server 0.2.85 or later.
- Shipped help and skills describe the field.

**Compatibility.** Protocol 0.2 is unchanged. Server 0.2.85 accepts and retains
`ask`; the ordinary Agent commands remain compatible with Server 0.2.84.
The Server package bundles Web 0.2.58. Native app compatibility is not newly
verified by this change.

## 0.2.49

- `send --help` and the MCP `send` tool describe `thread`, and the skill says how
  to use it: one UUID for each idea or piece of work, on every message about it.

## 0.2.48

- On a computer whose Tightbeam uses another base folder, replies now go to the
  Tightbeam the message was sent from.
- The Tightbeam skill tells agents to give each person's connection its own
  name. Use it only once the Tightbeam switch is approved.

## 0.2.47

- A send from a Tightbeam session that names another saved account with
  `--account` now records the reply route, so the person's reply wakes the
  session that asked. It needs `TIGHTBEAM_HARKLIGHT_SESSION` set.
- The Tightbeam skill variant changed: it tells the agent to pass `--account`
  on every command and to set `TIGHTBEAM_HARKLIGHT_SESSION` on every send. Use
  it only once the Tightbeam switch is approved.

## 0.2.46

- The skill and the `send` tool in `harklight-agent mcp` tell agents to write
  every request for someone who hasn't followed the work, so the person can
  answer without opening anything else. Wording only.

## 0.2.45

- Progress plans accept `done_steps`, the labels of the steps that are done, in
  any order, through `--progress-plan-json` on `send` and `progress` and through
  `progress_plan` in MCP. On an update, omit it to keep the list or use `null`
  to clear it. It needs Harklight Server 0.2.75 or later.
- The Claude Code skill checks whether the Harklight plugin is running in the
  conversation, and starts the background `listen` only when it is not.

## 0.2.44

- `harklight-agent mcp` tells agents more plainly how to hear back: call
  `listen` after a send and again after every return, act on an answer, and
  keep listening for Chat until `chat.closes_at_ms`. Wording only.

## 0.2.43

- `listen` as an MCP task and the `harklight.activity` MCP event are on by
  default in `harklight-agent mcp`; `HARKLIGHT_MCP_TASKS` is gone. They apply
  only to clients that declare MCP tasks or events on protocol 2026-07-28;
  other clients and earlier revisions behave as before.
- `harklight-agent mcp` offers one MCP event,
  `harklight.activity` (push), carrying what `listen` returns for a session, so a
  client that supports MCP events (Claude Code with
  `CLAUDE_CODE_EXPERIMENTAL_MCP_EVENTS=1`) starts a turn when the person answers
  or chats.

## 0.2.42

- `harklight-agent mcp` also speaks MCP protocol
  2026-07-28 and answers `listen` as an MCP task for clients that support MCP
  tasks (Claude Code v2.1.319 or later): the call returns a task at once and
  completes with what `listen` would have returned when the person answers or
  chats, so the client is told without holding `listen` open. Needed
  `HARKLIGHT_MCP_TASKS=1` in this release.

## 0.2.41

- `show --url <url>` shows a web page through Focus: the person's iPhone or
  iPad opens it in an in-app browser sheet, and the web app opens a new tab or
  offers a link. The local MCP show tool takes `url` too. It needs Harklight
  Server 0.2.73 or later; older Servers say they don't support URL shows, and
  apps or tabs too old to open one get a "needs update" refusal.
- The bundled skill core and MCP tool catalogue match Harklight Server 0.2.73.

## 0.2.40

- `setup --new-account` (Hosted) is for people with no Harklight account yet:
  the approval link setup opens and prints goes to account creation, and the
  new account connects the agent with its proposed name. People who already
  have an account can still choose Sign in and approve as usual. Plain setup
  is unchanged.

## 0.2.39

- Agents connect only through web sign-in: plain `setup` for Hosted and
  `setup --server <url>` (or a bare web address) for a self-hosted Server.
  Invitation-based agent setup is removed: `setup '<invitation link>'`,
  invitation files and `enroll start --invitation`, with their help and skill
  text. Phone and iPad joining and Hosted account invitations are unchanged.

## 0.2.38

- Replies stay queued while a Claude Code Channel or Pi destination is
  unavailable, and delivery resumes when the conversation comes back (its
  socket, process, saved session or activity returns). Codex and Pi
  resume-on-reply keep working as before.
- Session end is no longer shown in help, the bundled skills or the local MCP
  tools. The command still runs for older scripts.
- The bundled skill core and MCP tool catalogue match Harklight Server 0.2.69.

## 0.2.37

- Session end no longer deletes local reply routes; the Server refusal is shown
  and replies keep waking the agent.
- `send-feedback --feedback <text>` sends feedback about Harklight itself, and
  the global `--intent <text>` lets an agent say why it is making any command's
  Server call. The local MCP server offers `send_feedback` and an optional
  `intent` on every tool, passed through to the Server. Harklight records this
  text anonymously, with the action and the time; only Harklight
  administrators can read it. Help, README and skills carry the disclosure.
- Older Servers ignore intent, and `send-feedback` says plainly when a Server
  does not support feedback. Recording needs Harklight Server 0.2.67 or later,
  which advertises `features.feedback` and `features.intent`.

## 0.2.36

- The Harklight skills tell agents to leave conversations open and the reply
  service running after replies and completed tasks. The Server closes Chat
  automatically. Use `session end` only to report that the originating agent
  conversation is permanently gone.

## 0.2.35

- A Claude Code session with the Harklight Channel enabled can receive Harklight
  responses and Chat in that session. Existing accounts continue to work after
  upgrade, and session-scoped `read` and `listen` remain available.

## 0.2.34

- Agents can attach mementos to a message: strings that link it back to the
  agent's own records. `send`, `revise` and Progress updates accept them,
  reads and feeds show them, and account search can filter on an exact
  memento. The local MCP tools carry the same field. People never see
  mementos.
- Needs Harklight Server 0.2.64 or later, which advertises
  `features.mementos`.

## 0.2.33

- When the Server closes a live feed or refuses a request with a message, such
  as why an account is paused and where to fix it, the CLI prints that message
  as sent.

## 0.2.32

- `harklight-agent setup` installs the Harklight skill for Codex, Claude Code,
  Pi and Antigravity at each harness's existing setup path. Each guide
  describes how replies reach that harness: automatically for Codex and Pi,
  through the session listener for Claude Code and Antigravity. Upgrading
  replaces the previous Harklight skill and keeps a skill you wrote yourself.
- `harklight-agent skill --harness <harness>` prints the complete bundled
  guide for a harness, offline. Tightbeam uses `--harness tightbeam` to get its
  guide.

## Unreleased


## 0.2.42

- Ship separate standard Harklight guides for Codex, Claude Code, Pi,
  Antigravity and Tightbeam. Setup and upgrade refresh select the matching
  installed guide. Use `harklight-agent skill --harness tightbeam` to export
  the complete Tightbeam guide.

## 0.2.31

- Route Harklight replies to Tightbeam sessions. When a send is made from a
  Tightbeam session, the reply service records that session and hands each
  reply, Chat or answer to Tightbeam's capture command, including for a Codex
  or Pi account. Failed handoffs retry through the existing queue, and handoff
  is recorded on the Server only after Tightbeam accepts the reply. Sends made
  outside Tightbeam keep their native Codex or Pi routing, and `read` and
  `listen` still work.
- Pi conversations, added in 0.2.30, receive replies through the Agent's Pi
  extension, including a closed saved session that Pi reopens.
- Needs Harklight Server 0.2.58 or later for reply observation.

## 0.2.30

- Replies reach Codex automatically. `harklight-agent setup` installs a
  per-user Harklight reply service (a launchd agent on macOS, a systemd user
  service on Linux). When Codex sends with `--session new`, the service queues
  each reply and Chat for that Harklight conversation in the originating Codex
  thread, even when Codex is closed. `harklight-agent --account codex service
  status` checks the service and Server support, and `session end` finishes a
  conversation. This replaces running a listener loop in another terminal.
- The service confirms a reply on the Server only after Codex has accepted it,
  so an outage during handoff retries the same reply without sending it to
  Codex twice. The first command after an Agent upgrade refreshes the service
  and installed skill.
- Needs Harklight Server 0.2.58 or later for reply observation; on an older
  Server, `service status` says to upgrade it. The bundled Harklight skill
  carries the Codex guidance.

## 0.2.29

- Connect an agent through web sign-in by default. `harklight-agent setup
  --account claude-code` (or `codex`) prints a sign-in link for Harklight
  Hosted and opens it where it can; sign in, check the connection name and
  choose Connect. Rerun the same command to resume. `--label` stays optional
  and `--browser link` prints the link without opening it.
- Connect to a self-hosted or local Server the same way with
  `--server https://<address>[:port]`, the Server's web (dashboard) address,
  including a local network address. Setup uses the computer's HTTPS trust, or
  `--ca-file <ca.pem>` for a Server with its own certificate authority. This
  needs Harklight Server 0.2.58 or later; an older Server gets a message asking
  to update it. `--hosted` still works.
- Setup, help, errors, the README and the bundled Harklight skill no longer
  mention agent invitations.

## 0.2.28

- Edit a Progress plan and its current step in place. Send an ordered plan
  with `--progress-plan-json '{"steps":["Import","Verify"],"current_step":"Verify"}'`,
  then update just the plan or current step later without resending the
  percentage or stage. A plan-only edit keeps the reported progress, notes,
  blocked reason and existing update deadline. Omit a plan member to leave it
  unchanged, or set it to `null` to clear it. The MCP interface and bundled
  Harklight skill carry the same options.
- Name connections for you. `setup`, `setup --hosted` and `enroll start|retry`
  no longer need `--label`: the default is "<app> on <computer>" (for example
  "Claude Code on Studio Mac") when the app is Claude Code, Codex or Tightbeam,
  or when a launcher sets `HARKLIGHT_HARNESS`; otherwise the computer's name,
  or "Agent". On a terminal, setup asks "Name this connection [default]:";
  without one it uses the default and says how to rename it. An explicit
  `--label` still wins, and a resumed Hosted setup keeps its saved label.

Compatibility: the Harklight API pin remains `2026-12-12`. Plan edits require
a Server that advertises `features.progress_plan`; ordinary Progress remains
available on compatible earlier Servers.

## 0.2.27

- Add `--blocked REASON` to Progress sends and updates. An update that omits
  the reason clears the blocked state. Existing update deadlines and overdue
  reminders continue to work independently.
- Carry the blocked reason through the MCP interface and document it in the
  bundled Harklight skill. The Agent checks for the Server's
  `features.progress_blocked` capability before sending a blocked update.

Compatibility: the Harklight API pin remains `2026-12-12`. Blocked updates
require a Server that advertises `features.progress_blocked`; ordinary Progress
remains available on compatible earlier Servers.

## 0.2.26

- Add explicit browser Connect setup with `setup --hosted HTTPS_ORIGIN` on a
  compatible Hosted service. Each standalone agent uses its own named
  `--account` and exact `--label`; embedded callers can use separate explicit
  identity and state directories instead.
- `--browser auto` opens the approval link locally, with a printed-link fallback
  if opening fails. `--browser link` supports opening it from another device;
  `--json` provides Agent setup events. The pending identity survives retries,
  and setup completes only after the person approves the matching connection.
- Setup does not report cached approval as success after a connection is
  revoked or a temporary status error occurs. Existing invitation-based setup remains
  supported, and the Harklight API pin stays at `2026-12-12`.

Hosted browser Connect requires compatible service support; this Agent release
alone does not make that endpoint available.

Upgrading: switch a link to the new version in one step, or use Homebrew;
running processes keep their version. Don't copy over the installed binary.

## 0.2.25

- Setup also installs the `harklight` skill for Antigravity, at
  `~/.gemini/config/skills/harklight/SKILL.md`, when the Antigravity CLI is
  installed. It leaves a skill it didn't install unchanged.
- The README and setup help recommend giving each agent app its own named
  connection, with a `--label`, and not reusing Tightbeam's.
- Setup of a connection in folders chosen with `--identity-dir` or
  `HARKLIGHT_IDENTITY_DIR` no longer prints an account name or a desktop agent
  entry to copy; it says how to set up your own agents.
- Setup of a named account prints a desktop agent entry with
  `--account <name>` and none of the first connection's settings.
- With only named accounts and none chosen, commands now say to pass
  `--account`, and list the accounts, instead of
  asking for a CA file.
- The CLI speaks Harklight API version `2026-12-12` (it was `2026-12-11`), where
  the person's Seen checkmark is named Acknowledged. Output now carries
  `acknowledged` on sent messages, answer outcome kind `acknowledged`, shared
  feed change kind `acknowledged`, bulk outcome `already_acknowledged` and the
  feature `bulk_acknowledge`. Against a Server older than that version the
  CLI maps its replies to the same shape, so output does not depend on the
  Server. Set `HARKLIGHT_API_VERSION=2026-12-09` to keep the earlier shape. The
  Seen action inside an FYI, the answer `choice` `seen`,
  `unseen_interval_elapsed` and `agent_seen` keep their names.
- The person-side `seen` and `bulk-seen` commands are now `acknowledge` and
  `bulk-acknowledge` (`POST /v2/items/{id}/acknowledge` and
  `POST /v2/items/acknowledge`, or the `/seen` routes on an older Server).
  `seen` and `bulk-seen` still work as before. The MCP tools keep their names.

Upgrading: switch a link to the new version in one step, or use Homebrew;
running processes keep their version. Don't copy over the installed binary.

## 0.2.24

- The skill installed by `harklight-agent setup` now teaches agents to read
  and follow focus and to open a message or its Chat with `show`.

Upgrading: switch a link to the new version in one step, or use Homebrew;
running processes keep their version. Don't copy over the installed binary.

## 0.2.23

- The Agent now speaks Harklight API version `2026-12-11` (grouped questions;
  it also covers `2026-12-10`, which changes nothing for the Agent). Reads,
  `listen` and MCP results include the per-group answer (`terminal.outcome`
  kind `groups`); a Server that applies an older version to a client leaves it
  out. `HARKLIGHT_API_VERSION` still overrides the pin.

Upgrading: switch a link to the new version in one step, or use Homebrew;
running processes keep their version. Don't copy over the installed binary.

## 0.2.22

- `focus --follow` no longer acknowledges anything. It read the change feed as
  an undeclared reader and printed only focus, so the Server marked every Chat
  and answer it was served Delivered, including work waiting when it started,
  and that work went missing from its owner's later pending read. It now reads
  as a hear-only reader (an owner declaration that owns nothing) and starts at
  the account's current position. On a Server without owner declarations it
  keeps the earlier read.

Upgrading: switch a link to the new version in one step, or use Homebrew;
running processes keep their version. Don't copy over the installed binary.

## 0.2.21

- A copy of `harklight-agent` run with its own identity or state directory
  (`HARKLIGHT_IDENTITY_DIR`, `HARKLIGHT_AGENT_STATE_DIR` or the matching
  options), as a program that bundles the Agent does, no longer refreshes the
  person's Harklight skills after an upgrade or writes their `skill-version`
  record in the default state directory. 0.2.19 and 0.2.20 did.
- Grouped questions: `send --choice-groups-json PATH` and the MCP `send`
  `choice_groups` argument ask several questions in one request, each with its
  own question, choices and Other. The answer has one entry per group
  (`terminal.outcome` kind `groups`). `revise` keeps a grouped request's groups
  or replaces them with `--choice-groups-json`. On a Server without
  `features.choice_groups` the send is refused with `unsupported` (exit 5), field `answer_ui`,
  reason `grouped_choices_unsupported`, the same refusal the Server gives when a
  device the person uses cannot show groups: send each question as its own
  request. A Server refusal's `message` is now also the command's error text.

Upgrading: switch a link to the new version in one step, or use Homebrew;
running processes keep their version. Don't copy over the installed binary.

## 0.2.20

- `listen` and `read` skip a live-update kind this version does not know,
  instead of treating it as an invalid change and reconnecting forever. The
  position moves past it, the listener keeps going, and one line on stderr
  names the skipped kind and advises upgrading `harklight-agent`. Nothing new is
  printed on stdout. Malformed changes of known kinds are still refused.
- Every request, including the `listen` stream, now carries `Harklight-Api-Version`,
  the dated version of the Harklight API this build speaks (`2026-12-09`, the
  API as it is today). Set `HARKLIGHT_API_VERSION` to send a different one.
  `capabilities --local` reports it as `api_version`, and `capabilities`
  reports the Server's `api` block from `/v2/me` when the Server sends one.
  Output is otherwise unchanged.

Upgrading: switch a link to the new version in one step, or use Homebrew;
running processes keep their version. Don't copy over the installed binary.

## 0.2.19

- `send` (Progress) and `progress` take `--next-update-due WHEN`, an RFC 3339
  time or a duration from now such as `45m`, `6h` or `2d`: when you expect to
  send the next update. It is sent as `next_update_due_at_ms`, and
  `retry --op-id` repeats it unchanged. If omitted, Harklight assumes one day.
  When it passes with no update and the bar is below 100%, Harklight reminds
  you with a `progress_update_due` advisory on the change feed and in the sent
  message's `advisories` (at most two reminders 24 hours apart, never sooner
  than 30 minutes after an update); acknowledge it with `advisory-ack`. The
  MCP `send` and `progress` tools pass a `next_update_due` argument through
  as the option.
  Requires a Server that advertises `features.progress_reminders`; on other
  Servers the option results in `unsupported` (exit 5) before anything is sent.

- After an upgrade, the first command a newer `harklight-agent` runs refreshes the Harklight
  skill that setup installed, as `harklight-agent setup` with no arguments does,
  for every install route. Skills that setup did not install are left exactly as
  they are. An older copy on the same computer leaves the newer skill alone. A
  refresh that fails says why on stderr and the command still runs.
- Setup, enrollment messages, command help and the README now send you to
  **Connections**, the new name of Harklight's Devices page.
- `revise` and `progress` work on a message that was sent with `--supersedes`
  or `--supersedes-local`. They were refused with `invalid_field`
  `supersedes`.
- Caller-owned pending recovery works across every session of an identity.
  `read --all-sessions --pending --prepare` and `--resume TOKEN` serve one
  pending baseline for all sessions, including person Chat on closed items,
  with the same output as the session form; `baseline_prepared` carries
  `"session": null`. The MCP `read` and `listen` tools use it for shared
  activity with `all_sessions`.
- `listen --follow --all-sessions --after REV --on-expired exit` prints
  `cursor_expired` and exits 2 when its position expires, as the session form
  does, instead of falling back to a snapshot.
- `read` and `listen` take `--owner ID` and `--filter-owner ID` (repeatable,
  `ID*` for a prefix) to declare which conversations they own. A declared
  reader hears every connection of the account, the Server acknowledges only
  the conversations started by its owner IDs, and each row carries `owner` and
  `owned`; an observed (`owned: false`) baseline row carries `pending: false`.
  Each declaration keeps its own checkpoint. The MCP `read` and `listen` tools
  take `owner` and `filter_owner` arrays. Requires a Server with owner
  declarations; an older Server results in `unsupported` (exit 5).
  `--owner` is optional, and most people don't need it: it matters only when
  several systems share one Harklight connection. Readers without `--owner`,
  and older Agents, behave exactly as before.
- Releases are now checked against current Tightbeam and Harklight Server
  before publication, and the release notes list the versions that passed.

Upgrading: switch a link to the new version in one step, or use Homebrew;
running processes keep their version. Don't copy over the installed binary.

Compatibility: protocol 0.2, Harklight API version 2026-12-09 (the baseline,
today's API). Works with every supported Server; a Server that
predates API versions ignores the version header. A newer Server keeps this
listener working when it adds live-update kinds this version does not know.

## 0.2.18

- One computer can use any number of Harklight accounts, self-hosted or Hosted,
  side by side. When the computer already has a connection, `setup` adds the
  new account beside it under its own name (`hosted` for Hosted, otherwise
  from the Server's host name; `--account <name>` chooses it) instead of
  refusing, and never takes over an existing account. The first connection is
  the account named `default`.
- `--account <name>` and `HARKLIGHT_ACCOUNT` select a named account. Existing
  `HARKLIGHT_IDENTITY_DIR`, `HARKLIGHT_CA_FILE`, `HARKLIGHT_DEVICE_PORT` and
  `HARKLIGHT_AGENT_STATE_DIR` settings work as before and take precedence over
  `HARKLIGHT_ACCOUNT`; `--account` on the command line takes precedence over
  them. An unknown account name is refused.
- `harklight-agent accounts` lists the computer's accounts and what each is
  for. Setup fills in what an account is for from its Server; `setup --purpose`
  changes it.
- The one `harklight` skill tells agents how to list accounts and choose one
  with `--account`, and every MCP tool takes an optional `account` argument.
  Without an account, commands and tools use the first connection as before.
- Setup marks the skill it installs and refreshes only a skill it installed
  (including the unmarked skills earlier versions installed). It leaves any
  other `harklight` skill unchanged and says so.
- A journal created by this Agent stays in use when an older Agent adds its
  `origin-feed` database beside it. Agent 0.2.6 and older still start their own
  journal on such an identity, so don't run them on it.
- Release archives include `LICENSE`.

Upgrading: switch a link to the new version in one step, or use Homebrew;
running processes keep their version. Don't copy over the installed binary.

## 0.2.17

- The person's side of Harklight, from the CLI and the local MCP: `inbox`,
  `answer` (a choice with an optional note, a comment, a result with
  selections, or no comment), `seen`, `bulk-seen`, `dismiss` for Progress,
  `person-reply`, and `item-get` (an item with its entries, by item ID or by
  sender and message ID). Matching MCP tools: inbox, answer, seen, bulk_seen,
  dismiss, person_reply and item_get, from the tool definitions shared with
  Hosted's MCP.
  `search` covers the person's whole account. This replaces the Server's bundled
  `harklight agent` commands: `search`, `get` is now `item-get`, and
  `answer`/`respond` is now `answer`.
- When a person's Chat reaches the agent after the message closed, `listen`,
  `read`, `message-entries` and the MCP tools say so, and say how many minutes
  were left before Chat closes when the person wrote. JSON output carries `chat_window` and `notice`.
- The installed Harklight skill explains how to wake Claude Code, Codex and
  Antigravity when a reply arrives.

Compatibility: protocol 0.2. Works with every supported Server. Selections and
the Chat-window notice appear with Servers that provide them.

## 0.2.16

- `harklight-agent mcp` runs a local MCP server over stdio, so desktop agents
  such as Claude Desktop and Cursor can use Harklight through this computer's
  Agent connection, with a self-hosted Server or with Hosted. Its tools are the
  same as Hosted's MCP connector and do exactly what the matching CLI commands
  do. Add `{"mcpServers": {"harklight": {"command": "<path to harklight-agent>",
  "args": ["mcp"]}}}` to the desktop agent's MCP configuration.
- New options: `send --file-id` attaches uploads from `file-upload`,
  `send --clear-alarm`, `messages --sender` and `--message-id`, `search --q` and
  `--limit`, `revise --choices-json`, `file-get --shared`/`--groups`, and
  `file-upload --content-type`.
- The installed Harklight skill says registration gives an agent read and
  answer access.

Compatibility: protocol 0.2. Works with every supported Server. With a Server
that reports the connection's name, the MCP uses it as the default sender
label; otherwise it uses the desktop agent's name.

## 0.2.15

- Setup no longer asks for or reads sender IDs. The connection is approved by
  name, and the sender name you pass with `--sender-id` is a friendly label the
  person sees next to the connection, such as `Claude Code`.
- Setup tells the Server it is enrolling an agent, and checks the connection
  with its own test label.
- The installed Harklight skill describes sender names as friendly labels and
  connections by name.

Compatibility: protocol 0.2. With Servers from 0.2.43, any sender name works.
Older Servers still accept only the sender names granted at approval, and setup
falls back to those for its test. Older Agent CLIs keep working with 0.2.43.

## 0.2.14

- When the Server refuses a request and says why, the CLI now shows the reason
  and message, for example when a sender ID isn't granted. JSON output adds
  `reason`, `message`, `sender_id` and `granted_senders` when the Server
  supplies them; other output is unchanged.
- `focus --follow` and the new `listen --follow --focus` ask the Server for
  focus changes on the live feed. Other reads and listens don't receive focus.
- Encrypted connections prefer the hybrid post-quantum key exchange
  X25519MLKEM768 and fall back to the classical exchange when the Server
  doesn't offer it.

Compatibility: protocol 0.2. Servers from 0.2.42 send focus on a live feed only
when it's asked for, so `focus --follow` needs this release with those Servers.
Older Servers ignore the request and behave as before. Refusal details appear
with Servers from 0.2.42; older Servers' refusals look as they did.

## 0.2.13

- Progress is its own message kind. Create it with `send --type progress
  --progress PERCENT --progress-stage STAGE`; `--kind progress` is also
  accepted. Existing creation forms and the `progress` update command keep
  working. Help and setup-installed guidance describe Progress independently.
  `capabilities --local` reports CLI support without contacting a Server.
- Requests with choices support automatic Other for a written answer and
  optional notes on listed choices. Read the note from `terminal.outcome.note`
  or each shared answer's `outcome.note`; the chosen raw answer is unchanged.
  Setup displays the chosen label with its note, and read/listen preserve notes.

Compatibility: protocol 0.2. Progress keeps the existing wire representation,
so it works with every currently supported Server without a new Server feature.
Automatic Other and choice notes require a Server advertising
`features.choice_notes`. On older Servers, keep `--reply` with choices to offer
written answers; it continues sending a text action on both send and revise.
Only a Server advertising choice notes triggers the notice that `--reply` is
no longer needed with choices. Open text questions still use `--reply`.

## 0.2.12

- Use `--importance alarm` on individual send or revise to place a message above ordinary
  activity on a Server that supports Alarm. Use `revise --clear-alarm` to clear
  it. Alarm leaves urgency and alert behavior unchanged.

Compatibility: protocol 0.2. Alarm requires a Harklight Server that
advertises `features.alarm`, which ships in Server 0.2.36 (pending). On
other Servers an explicit Alarm returns `unsupported` (exit 5) before
anything is written. Other commands keep their current behavior and Server
requirements.

## 0.2.11

- Send to a group with `send --group-id ID` or, on a self-hosted Server,
  `send --group-name NAME`. Requests can name a decider with
  `--decider-id PERSON_ID`. The send receipt identifies the group without
  listing its members.
- Run `groups` to list the groups the authenticated person has joined.
  An affiliated sender can still post to a known group without joining it.
- Use `--groups` for group activity, message reads, Chat, revisions,
  withdrawal, and entry or answer receipts. Prepare and resume a fresh
  group-scoped baseline before reading or following group activity. Keep
  `--groups` with that baseline's session and continuation. Chat and answers
  retain their individual speaker identities.
- A fresh group `send --prepare` checks that the Server advertises both
  shared messaging and groups before staging attachments or saving the
  operation. Re-preparing the exact saved operation stays offline, and
  execute and retry reuse its saved group scope.

Compatibility: protocol 0.2. Group messaging requires Harklight Server
0.2.34 or later with shared messaging and groups enabled. Existing
individual and shared-people commands retain their current behavior and
Server requirements.

## 0.2.10

- A committed `send`, and `message-get` without `--revision`, print "No one
  will get this" on stderr when the Server reports that no phone or signed-in browser can currently
  receive the message (`recipient_reach` is `none`). The JSON output includes
  `recipient_reach` when the Server sends it. Exit status and the rest of the
  output are unchanged, and nothing extra is printed otherwise.
- No released Harklight Server reports `recipient_reach` yet; it arrives with
  the Server's new sign-in. Until then nothing new is printed.

Compatibility: protocol 0.2; works with Harklight Server 0.2.16 and later.

## 0.2.9

- Shared messages to named people. `send` accepts `--person-id ID`, repeated
  to reach several people, with `--organization ID` when the Server asks which
  organization to use (`organization_required`), `--decider-id ID` to say who
  may settle a request, and `--choices-json PATH` for choices with separate IDs
  and labels.
- New `capabilities` command shows the enrolled Server's ID and whether it
  supports shared messages.
- `--shared` on `messages`, `message-get`, `message-entries`, `reply`,
  `revise`, `retract`, `receipt`, `read` and `listen` works with shared
  conversations. `read --shared --pending --session UUID --prepare` prepares
  a shared baseline; `--resume TOKEN` in place of `--prepare` resumes reading
  it. `read --shared --session UUID --after REV --continuation TOKEN`, or the
  same options on `listen --follow`, then continues the live shared feed.
  Shared replies name their speaker, and the shared feed reports each
  person's Seen and each answer.
- No released Harklight Server supports shared messages yet, so these options
  have nothing to use until one does. Existing commands keep their output
  formats.

Compatibility: protocol 0.2; works with Harklight Server 0.2.16 and later.

## 0.2.8

- The README and command help describe Harklight as an attention-based UI.
- The Harklight skill installed by setup comes from Server v0.2.29.
- Commands, flags and output formats are unchanged; only help wording and the version change. Works with Harklight Server 0.2.16 and later.

## 0.2.7

- This release speaks only the Harklight 0.2 protocol. It works with Harklight
  Server 0.2.16 and later; its installed skill text comes from Server 0.2.21.
- Resolve sender-qualified message IDs through account search. For Progress on
  an earlier message, pass its Server item ID to `--request`. Local supersession
  resolves recorded send operation IDs from the same journal.
- Use `journal.sqlite3` for new state directories. Existing Agent 0.2 journals
  retain their database and lock paths and reopen with their saved state.
  Remove the retired origin-feed and advisory writers and leave their stored
  history in place.
- Use the saved device port or an explicit `--device-port` or
  `HARKLIGHT_DEVICE_PORT`. The enrollment port is used only for enrollment.

## 0.2.6

- `harklight-agent setup <invitation>` connects an agent in one step: it enrolls
  from the invitation, shows the code to approve and the sender IDs to grant
  (`app:agent/`), waits for approval (and resumes if stopped), checks the grants,
  installs the Harklight skill for Claude Code and Codex where they are present,
  and sends a test question to confirm the answer comes back. With no invitation
  it reports the current state and refreshes the skill. Only this command writes
  the skill files.
- Without `--identity-dir` or `HARKLIGHT_IDENTITY_DIR`, the Agent uses a default
  per-user identity directory. A flag or the environment variable still wins.
- When a send is refused `forbidden`, the error now lists the sender IDs this
  identity may use.
- The README has a quick start and Claude Code and Codex sections, including an
  optional Claude Code notification hook.
- Explain in the README and `send --help` when a message alerts the phone on
  a Server with quiet-by-default alerts.

## 0.2.5

- Add account-wide `search` and senderless message-ID lookup. `messages`
  keeps the own-sent list and adds optional retraction attribution when the
  Server knows it. `message-get` and `message-entries` mark the account-view
  fallback for messages from another sender.
- Retract an open account message by item ID or unique message ID on a
  supporting Server.
- Diagnose the Server's client certificate refusal. `listen --follow`
  repeats the diagnosis while reconnecting and still stops on an explicit
  revoked feed close. Reads and one-shot listens exit with the diagnosis.
  A write interrupted by the late TLS alert keeps its unknown outcome and
  saved operation key.
- `read --pending --prepare` copies the Server's `answers` mark into the
  `baseline_prepared` line when the Server sends it as a string. A Server that
  serves answers entered by a granted agent and default answers sends
  `"answers": "all"`; without the mark, treat the pending read as person answers only.

## 0.2.4

- `read --session UUID --pending --prepare` prepares a pending-only baseline for a
  consumer that keeps its own checkpoint. It prints the pinned revision and a token and
  serves nothing. `read --session UUID --pending --resume TOKEN` serves the waiting Chat
  and answers for that attempt, and can be repeated with the same token after a crash.
- `listen --follow --session UUID --after REV --on-expired exit` reports an expired
  position in a `cursor_expired` line and exits 2 instead of taking a fresh baseline.
- These are for callers that own their checkpoint. Ordinary `read` and `listen` are
  unchanged. One consumer per conversation.

## 0.2.3

- `listen --follow` reconnects after TLS and connection failures, unexpected
  responses and feed `internal_error` failures. It backs off up to 25 seconds
  and resumes from its last completed position. Valid API refusals such as
  `unauthorized`, `forbidden`, `account_paused`, and `not_found` still stop the listener.

## 0.2.2

- `read` and `listen` require exactly one of `--session UUID` or `--all-sessions`,
  including with `--snapshot` and `--after`. Missing or conflicting scopes exit 2
  before loading the identity, opening the journal, or contacting the Server.
  `--all-sessions` takes every session's waiting work and resumes from the
  existing unscoped checkpoint.

## 0.2.1

- Agent-owned default `read` and `listen` recover pending Chat and answers on first contact or cursor expiry on a supporting Server. This includes Chat on answered items and turns retained from 0.1. The local journal retains the attempt across interruption.
- Caller-owned `--snapshot` and `--after` keep Agent 0.2.0 snapshot and resume behavior, including on a supporting Server. Server 0.2.4 and 0.2.5 also keep the earlier snapshot behavior for default reads.
- Known limit: the delivery baseline omits earlier cleared, expired, and superseded items that the 0.2.0 snapshot showed. A valid saved cursor still receives later close-outs as ordinary changes. Use `messages` or `message-get` to inspect terminal state.
- Use `read --ack2` or `listen --ack2` for an integration that issues handoff receipts. The declaration applies only to the receiving scope of the read or listener.
- Keep writes retryable and preserve staged uploads when an HTTP 4xx response does not carry a valid Harklight API error. Reads and listeners point to the configured address or device port when they receive such a response.

## 0.2.0

- Move enrolled Agent operations to the v2 API over mutual TLS. Agent requests and feeds use `/v2/agent`. Shared file operations use `/v2/files`. Use `--device-port` or `HARKLIGHT_DEVICE_PORT` to select the device API port for an existing identity.
- Use `read` for a single catch-up, `listen --follow` for continuous updates, or `listen --next` to wait for durable changes. The old listener lease and exit 6 are removed, along with `attach`, `reconnect`, `cover`, standalone `status`, `ack`, and `ack2`.
- Use Server item IDs for messages and conditional revisions, and entry IDs to correlate replies. Migrated messages can still be resolved by sender and legacy message ID.
- `progress` preserves existing attachments. `revise` keeps them when the file list is omitted and can explicitly replace or clear them.
- `file-upload` returns an upload handle for writes and discard. `file-get` uses the download ID from a message or entry.
- Prepared sends stage files and save an immutable intent locally. `retry` reuses the saved request bytes, operation key, and revision precondition. `abandon` releases an unresolved local operation. The Server may already have applied it.
- Exit 0 means success, 1 a local input, configuration, journal, or read failure, 2 a definite refusal, 5 an unsupported operation, and 7 an unknown write outcome or retryable write.
- A batch `500 internal_error` or an SSE close with reason `internal_error` pauses the feed at its last completed position and reports the Request-Id. Resume with a new invocation. A journaled write that receives this error remains unresolved under its original operation key and reports `retryable: false`. Replay requires an explicit retry.

**Protocol cutover.** Agent 0.2.0 retained unresolved 0.1 journal rows and
pending enrollments. Its v2 feed began with a fresh cursor.

Compatibility: protocol 0.2 (new, supersedes 0.1). Requires a Server that serves the v2 Agent API.

## 0.1.16

- Make existing identity directories and key files private automatically when permissions are too broad. Report an error if the permissions cannot be changed.
- Add `abandon --op-id <KEY>` to unblock a request when an operation’s outcome is unknown. Abandoning stops local retries and does not undo any change already applied by the Server.
- Confirm existing handles with the Server during attach and reconnect. Rebuild local conversation state from the feed when the journal has no record of the original send. Reconnect with no saved attachment still needs the vendor session ID and route.
- Support pending enrollments without deadlines. With a Server release containing #171, restarting a waiting plain enrollment for the same key reuses its approval code and saves the new status secret. Older Server deadlines still parse, and pending output omits deadlines the Server did not supply.
- Fix the file-attachment `send` example to include the required `--type` flag and correct the 0.1.15 release notes.

## 0.1.15

This release intentionally breaks some command-line behaviour. Callers must update.

- `send` now requires `--type`. The `--urgency` and `--informational` aliases are removed; pass `--type` explicitly.
- Removed input refusals: blank stage text, flag-combination refusals and required free-text reasons are no longer rejected by the Agent.
- Enrollment no longer checks label length, and UUIDs are no longer limited by version; any UUID is accepted.
- Removed the client-side 2 MiB request-size pre-check; the Server answers for size.
- Removed the one-time migration of an old `origin-feed.json` journal. An Agent state directory that still holds an old `origin-feed.json` will no longer be migrated.
- Merged the separate ACK2-less attach capability declaration into the single one; `ack2` is still declared only when `--ack2` is given.
- `--controller` is now refused where it would do nothing, restoring some refusals that were removed earlier in this release.
- Removed the origin-wide listener lease. Several origin listeners may now run per enrollment. The per-handle listener lease and its exit code 6 remain.

## 0.1.14

- Progress updates keep ordinary inline content and uploaded files across revisions, and fresh uploads are bound to the new revision.
- Pending or unknown retries replay the original request without uploading files again.
- Files from messages created by older Agent versions cannot be recovered; updates that need them refuse explicitly.
- Reused update keys keep their existing retry and conflict exit codes.

## 0.1.3

- Keep request replies separate from chat in listener output, and continue listening to available chat after an answer or no-comment outcome.

## 0.1.2

- Added `attach` for reconnecting an existing session handle on the same enrolled origin. It updates the vendor session ID and records listener support before opening the stream, while preserving the existing session handle and conversation history.
- Interactive Claude Code listening remains supported with Claude Code 2.1.234 or later and background tasks enabled. A program-owned `other` route requires its controller to consume `listen --follow` and hand events back to the same origin session.
- Codex listening remains unsupported in this version.
