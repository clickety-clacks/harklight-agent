# Agent end-to-end suite

The real `harklight-agent` (CLI and MCP) against a real Harklight Server. Python
3.12 or later, standard library only.

```sh
e2e/run --stack <stack.json> --select <areas|all> --out <dir>
```

This is contract C2 of `clickety-clacks/harklight-e2e`. The stack comes from the
fixture in harklight-server (`scripts/e2e-stack/`). Set:

| Variable | Meaning |
|---|---|
| `HARKLIGHT_E2E_STACK_TOOL` | the fixture's `stack` script |
| `HARKLIGHT_E2E_CLAUDE` | Optional absolute path to a Claude Code CLI (v2.1.319 or later), for AG-20, AG-21 and AG-21b. AG-21 and AG-21b start it in tmux from a clean profile in the journey's home; a test key in `ANTHROPIC_API_KEY` is approved there |
| `HARKLIGHT_E2E_CLAUDE_PLUGIN` | Optional checkout of `clickety-clacks/harklight-claude-plugin` at the revision under test, for AG-21b |
| `HARKLIGHT_E2E_HOSTED_STACK` | Optional path to the Hosted repository's `e2e/stack/hosted-stack`, with `--stack` naming a Hosted stack's `stack.json`: AG-21b then runs on Hosted (cross-system journey XJ-6), with a fresh Hosted account, an Agent connected to it through the Hosted connect page, and the person answering and Chatting in the Hosted Web inbox (`hosted-stack person`) |
| `HARKLIGHT_E2E_PI` | Optional absolute path to a Pi CLI, to check real open and closed sessions in AG-16 with a local fixture model |
| `HARKLIGHT_E2E_AGENT` | the `harklight-agent` binary under test |
| `HARKLIGHT_E2E_SERVER_PACKAGE` | the Server release archive under test (IN-01, UP-01) |
| `HARKLIGHT_E2E_PREVIOUS_SERVER_PACKAGE` | the release before it (IN-01b, IN-01c, UP-01) |
| `HARKLIGHT_E2E_AGENT_PACKAGE` | the Agent release archive under test (IN-01, IN-01e) |
| `HARKLIGHT_E2E_UPGRADE_SERVER_PACKAGE` | set by the release run's upgrade leg: UP-01 upgrades the stack's Server package to this one |
| `HARKLIGHT_E2E_PREVIOUS_AGENT` | an older `harklight-agent` binary for the upgrade journey (AG-12g) |
| `HARKLIGHT_E2E_REAL_SERVICE` | Set to `1` only on a disposable Linux machine to run IN-01d against the user's real systemd user manager and lingering. Run it from a login session, not from a user service; the machine needs an SSH server, which IN-01d logs in to with a throwaway key |

Without an archive the install journeys report `not_run`.

A journey for a feature the Server under test predates (owner declarations, shared messages, Progress reminders, grouped choices, the Chat window setting) is left out of `result.json`, and its `note` names it and says why.

`--only AG-03,AG-06b` runs single journeys by hand.

By hand:

```sh
stack up --root /tmp/hl --server-package harklight-server-<version>-linux-x86_64.tar.gz
HARKLIGHT_E2E_STACK_TOOL=$(which stack) HARKLIGHT_E2E_AGENT=$PWD/target/debug/harklight-agent \
  e2e/run --stack /tmp/hl/stack.json --select all --out /tmp/hl-out
stack down --root /tmp/hl
```

`<dir>/result.json` has one row per journey. `<dir>/evidence/<journey>/commands.log`
has every command the journey ran and what it printed.

## Journeys

| Journey | Covers |
|---|---|
| AG-01 | web sign-in setup, enrolment, owner approval, named accounts, capabilities |
| AG-01b | setup installs the right harness guides, Tightbeam exports its complete guide offline, and an upgrade (set `HARKLIGHT_E2E_PREVIOUS_AGENT`) refreshes earlier setup-owned skills including a known unmarked copy. User-owned skills stay intact, a failed refresh can retry, and an older Agent leaves a newer copy's skill in place |
| AG-18 | anonymous feedback and intent through CLI/MCP, exact Unicode and multiline text, empty text, owner-only logs with text/action/time, no message or feed effect, older-Server behavior |
| AG-17 | CLI and MCP mementos: exact readback, revise and Progress replace/keep/clear, search match/no match and cross-connection reads; on older Servers, clear refusals for send and search |
| AG-24 | inline HTML on `send` and `revise` (`--html`, `--html-file`): stored and read back verbatim, kept when a revise leaves it out, replaced by an HTML-only revise, conflicting and unreadable options refused; on older Servers the title and body are sent with a warning. Every harness's exported skill says to use inline HTML whenever a visual depiction communicates best and to keep title and body meaningful; from Server 0.2.108 the Server's served `/agent-skills/core.md` says the same |
| AG-24b | inline HTML as the person and the agent read it: present on the person's item and the agent's read, kept by a body-only revise, replaced by an HTML-only revise and cleared with `--clear-html`, each a new visible revision; every revision's history keeps its own HTML for both; title and body stay as the fallback; a non-string `html` is refused naming `message.html`; a message without HTML has none; a Progress message keeps its HTML through a Progress update. Not run on a Server that does not advertise `message_html` |
| AG-02 | every kind of message and option; get, list, entries, search, paging |
| AG-02c, AG-02d | a send without a thread (CLI, MCP, empty `--thread`, retry, shared) is given a new UUID thread, returned with the reminder; a passed thread is kept with no reminder; revise and supersede keep it; a revision into a lone assigned thread joins it; get, list and search (CLI and MCP) show it to the agent. The person's client (signed in on the Web; fixture devices are agent connections) sees no thread while a message is alone in its assigned thread; when a second message joins, the person's change feed and item reads carry the thread on both. Left out on a Server that assigns no thread |
| AG-08c | Focus thread shows from the CLI and local MCP, with the older-client fallback; a thread show for a message alone in its assigned thread arrives as a message show |
| AG-03, AG-03b | revise, retract, lifecycle, supersede, end session |
| AG-04 | the person's inbox and answers, Acknowledge (and its earlier name `seen`), dismiss; the agent's wake, result and receipt |
| AG-05, AG-05b | Chat both ways and delivery marks; the Chat window closing |
| AG-06, AG-06b | the change feed across restarts; lost answers and broken connections |
| AG-07 | files |
| AG-07b | files on answers: a choice with a note and a written answer carry an image and a document; `listen`, `read`, `message-get` and the person's item show them beside the answer, and `file-get` downloads the same bytes; an answer without files shows none; on a shared request the sender's answer event and `message-get --shared` carry the file, and `file-get --shared` downloads it. Left out on a Server that keeps no files on answers |
| AG-07c | more on files in answers: a keyed retry of an answer with a file replays the first; the person's item, both change feeds and the person's own download carry it; it survives a restart; on a Request sent without a session, a file answered from another of the person's devices stays on the answer, and the person's other device and the agent download the exact bytes, after that device is removed and through restarts, whether it is removed before or after a restart; a choice with a note and no files, and an empty file list, show no files; an answer naming a discarded upload is refused and leaves the request open; on shared requests, a choice with a note and a file answered after the sender closes Chat, and a written answer with a file, reach the person's and the sender's reads with the exact bytes, and a shared answer without files has none. Left out on a Server without answer files or shared messages |
| AG-08 | focus, Show, priority, and the advisory for a message left unopened |
| AG-08b | Focus URL shows from the CLI and local MCP to a connected feed, conflicting arguments, and clear refusals for older clients and Servers. Enables `ATTENTION_SERVER_FOCUS_URL_SHOW` in a separate Server when needed |
| AG-09 | shared messages and groups; caller Teams maps, missing keys, mapped named/group recipients and deciders, answer and Chat attribution. With `HARKLIGHT_E2E_HOSTED_STACK`, a fresh Hosted organization covers map readback, attributed replies and observed Chat/answer receipts through local and remote clients; recipient actions use the enrolled synthetic person through Agent inbox/answer/person-reply |
| AG-10 | one MCP session that calls every tool |
| AG-13f | Progress plan `done_steps` through the CLI and MCP: set on create, changed out of order on update, kept when omitted, cleared with null, and absent from a plan that never set it. Not run on a Server that does not advertise `progress_plan_done_steps` |
| AG-13g | Progress plan `current_steps` (several active steps) through the CLI, read by the agent and the person: set on create, kept when a plan edit omits it, replaced, winning over a `current_step` sent with it, kept through an ordinary report, replaced by a lone `current_step`, cleared with null. `current_step` always reads as the first active step, and each new report's `step` snapshot is that step. Not run on a Server that does not advertise `progress_plan_current_steps` |
| AG-19 | `listen` as an MCP task (protocol 2026-07-28, no setting needed): discovery, events, a working task that outlasts `timeout_seconds`, completion with the person's Chat, resuming on a new connection, failure and cancel; a 2026-07-28 `initialize` and a plain `listen` behave as before |
| AG-21 | a real interactive Claude Code CLI (v2.1.352 or later, `CLAUDE_CODE_EXPERIMENTAL_MCP_EVENTS=1`, in tmux) subscribes to the `harklight.activity` event, sits idle, and starts a turn that reports the person's Chat. Not run unless `HARKLIGHT_E2E_CLAUDE` names the binary and tmux is installed, and not run when Claude Code is signed in with an API key (`ANTHROPIC_API_KEY`): Claude Code offers MCP event subscriptions only to a claude.ai sign-in on a Pro, Max or Ultra plan |
| AG-21b | the Claude Code plugin at `HARKLIGHT_E2E_CLAUDE_PLUGIN`, installed into a clean profile, with a real interactive Claude Code in tmux sending through the `claude-code` account and the Agent's reply service: each Chat, answer, Seen and No comment starts exactly one turn in the conversation that sent the message, including after `/clear`, `/resume` and a restart of Claude Code; a reply that comes while that conversation is closed arrives when it opens again; neither Claude nor the plugin runs `listen` or `read`. `run` takes the stack Server to use. Not run unless `HARKLIGHT_E2E_CLAUDE` and `HARKLIGHT_E2E_CLAUDE_PLUGIN` are set and tmux is installed |
| AG-20 | a real Claude Code CLI (v2.1.319 or later) calls `listen` as a background MCP task and is told the person's Chat without a new prompt. Not run unless `HARKLIGHT_E2E_CLAUDE` names the `claude` binary |
| AG-13, AG-13b | Progress due time (`--next-update-due`) on send and update, CLI and MCP, and its one-day default; a `progress_update_due` reminder on the feed, in the sent message's advisories and acknowledged. Not run on a Server that does not advertise `progress_reminders`; AG-13b waits up to 40 minutes for the first reminder |
| AG-15, AG-15b, AG-15c | grouped choices, as the Server serves them, on their own Servers: one request with several questions, each with its own choices and Other; refusals; one answer per group read by the person and the sending agent; a shared request answered per person; an old and a new phone on one account (the grouped send refused with the split message) and a person with only new devices (accepted, answered per group; an older client sees it answered without the groups outcome). Made with direct requests that declare API version 2026-12-11 |
| AG-12 to AG-12l | owner-declared delivery: systems sharing a connection hear everything and acknowledge only their own conversations; filters, long declarations, late declaration, one identity dir across a restart, upgrade from an older Server and Agent (set `HARKLIGHT_E2E_PREVIOUS_AGENT` to an older `harklight-agent`), listening that follows the owner, a Server rollback and re-upgrade, shared conversations and their receipts from another connection, a connection removed during a baseline, a `focus --follow` follower that acknowledges nothing |
| AG-14 | grouped questions through the CLI and MCP, on its own Server: refused while the person's app declares an older API version, then send, the per-group answer, message-get, revise; on a Server without them, the split-your-questions refusal |
| AG-16 | setup and upgrade start one reply service, Codex receives ordinary and group replies, receipts retry without queuing Chat again, scoped read/listen coexist with the service, Tightbeam captures and retries typed updates across accounts, including a named account used where another identity is inherited and a Tightbeam in another base folder, optional real Pi covers open and closed delivery, and last disconnect uninstalls the service. A shared Agent serves two unenrolled clients, retains their conversation across a restart, and sends a reference-only Tightbeam wake. Through the shared Agent, `item-get` reads the connected person's request and conversation at its current revision; an `answer` naming a revision that has changed is refused as stale and the request stays open for the person; an `answer` to the current revision shows on the person's own device as their choice and note and reaches the sending conversation as the person's answer. Remote Progress sends and percent/stage updates read back as new revisions; a lost update response settles through `retry --op-id` without another revision, and a plan-only edit preserves the report. Remote Teams maps stay account-scoped, mapped groups support lookup/revise and attributed Chat, and reused sessions wake with the originating message's team and scope. Fresh observed shared/group Chat and answer receipts commit without another reader serving them first. On a Server that advertises `reply_session_listening`, the person sees conversations with a registered reply route as listening while the service runs, including a route added while its feed is already streaming; a conversation with no route, or any conversation once the service stops, shows not listening; and a listening conversation's Chat stays pending until its harness takes it. With more than 300 registered routes (a declaration too large for a request header) the service still follows the feed and delivers, and routed conversations still show listening. Against an older Server the routed conversations keep their earlier not-listening state and the service logs no error. With `HARKLIGHT_E2E_PREVIOUS_SERVER_PACKAGE` set to a release that offers observation but not `reply_session_listening`, that Server is upgraded under a running reply service (routed conversations become listening without a restart) and rolled back again (replies still arrive, conversations stop listening, no declaration error). A Claude Code stand-in that listens only on `channel.sock` (plugin 0.2.1 and earlier) is offered each reply once; one that also listens on `confirmed.sock` (plugin 0.2.2 and later) keeps a reply pending when it goes away before confirming, whether or not it read the offer, gets it again with the same ID when the conversation reopens, and after confirming is not offered it again |
| N-01 | push registration; the alerts and count updates sent to the registered address |
| IN-01, IN-01b, IN-01c | install from the release archives; the installer's upgrade; a release that fails to start. Not the installer's rollback or a store-check refusal |
| IN-01d | real-service mode: starting with lingering off, setup turns it on by itself and installs the reply service as a systemd user unit with no input, the service belongs to the user manager rather than the shell, a person's answer wakes the originating Tightbeam session exactly once before and after the user manager exits and a new login (SSH to localhost with a throwaway key) starts it again, and with lingering off and the request to turn it on refused, setup shows the lingering guidance. Not run unless `HARKLIGHT_E2E_REAL_SERVICE=1`; the Tightbeam CLI is stood in for |
| IN-01e | the release gate on the Agent archive (`HARKLIGHT_E2E_AGENT_PACKAGE`): customer text inventoried from each of the four prepared archive names, where the README, command help and printed skills carry the rewritten customer wording and none of the passages a customer reader flagged in an earlier package (`tests/fixtures/flagged-customer-text.json`) returns, Check A clean on the built archive and its sealed release text, whose pre-tag compare link is checked against the sealed source commit and whose candidate release page resolves to the sealed notes, while a compare link to another tag blocks; a planted internal record blocked and suppressed only by an exact approved allowlist entry; the release workflow's publish form asks only for the prepare run and its gate step passes no reader report; publication accepts sealed clean Check A with no reader report and refuses Check A reports not sealed into the proof, another tag, source or prepare run, a missing proof or sealed Check A report, tampered archives, inventories, Check A reports, formula or release notes, a sealed blocked Check A or Check A for another inventory, each for its stated reason. Three archive names hold copies of the Linux archive; release notes and compatibility are stood in for, and the candidate is labelled with a public released commit. Check A needs the network for public links. No release is made |
| UP-01 | what an agent and a person did before a Server upgrade is still there after it; new messages work (area `upgrade`) |

AG-07b and AG-07c are left out when an older Server rejects answer `file_ids`
with `400 invalid_field`; other answer failures still fail the journey.

AG-11 is this same suite run against the previous Server release; the runner
chooses the stack.

## How journeys are written

- Everything about a Server comes from `stack.json`; the stack changes only
  through the fixture's verbs. A journey that needs a start-up setting (shared
  messages, a short Chat window) starts another Server in the same stack root.
- Assert what a person or an agent sees.
- Wait for a condition with a deadline; never sleep for a fixed time.
- Titles and sender names are unique per run.
- `proxy.py` sits between the Agent and the Server to lose or cut connections.
- `push_sink.py` stands in for the push relay and Apple. N-01 starts its own
  Server pointed at it.
- The install journeys start from release archives in their own scratch folder.
  The installer drives `systemctl --user`; `service_manager.py` stands in for it,
  so no real service on the host is touched. IN-01d is the exception: it uses the
  real systemd user manager and lingering when `HARKLIGHT_E2E_REAL_SERVICE=1`.
- Where the app does something the Agent has no command for (focus, groups), the
  journey makes that request with the person's enrolled device identity.
