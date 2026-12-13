"""AG-05 Chat round trip and delivery marks, and the Chat window closing."""
import time

from harness import wait_until

from . import Journey, NotRun, DoesNotApply


def chat_line(item, text):
    return lambda l: l["kind"] == "entry" and l["data"]["item_id"] == item and l["data"].get("text") == text


def run(j):
    agent, phone = j.agent(), j.device()

    def entry(item, text):
        found = phone.ok("item-get", "--item-id", item, "--entries")["entries"]["entries"]
        return next((e for e in found if e.get("text") == text), None)

    sent = j.send(agent, "--choice", "Yes", "--choice", "No")
    follow = ["--session", sent.session, "--ack2"]

    # Person to agent: the chat wakes the listener; both delivery marks.
    waiting = agent.stream("listen", "--next", *follow)
    phone.ok("person-reply", "--item-id", sent.item, "--text", "why?")
    woke = waiting.event(chat_line(sent.item, "why?"), "the person's chat")
    j.equal(waiting.wait().code, 0, "listen --next wakes on a chat")
    j.equal(woke["data"]["author"], "person", "the entry is the person's")
    mark = wait_until(lambda: entry(sent.item, "why?")["delivery"]["delivered"] and entry(sent.item, "why?"),
                      "the delivered mark")
    j.equal((mark["delivery"]["delivered"], mark["delivery"]["acted"]), (True, False),
            "delivery to the agent marks the chat delivered, not yet acted on")
    agent.ok("receipt", "--item-id", sent.item, "--entry-id", woke["data"]["entry_id"])
    mark = wait_until(lambda: entry(sent.item, "why?")["delivery"]["acted"] and entry(sent.item, "why?"),
                      "the acted mark")
    j.check(mark["delivery"]["acted"], "the receipt marks the chat acted on")

    # Agent to person, correlated to the chat.
    replied = agent.ok("reply", "--item-id", sent.item, "--body", "because", "--in-reply-to", woke["data"]["entry_id"])
    j.equal(replied["kind"], "committed", "the agent's reply commits")
    got = entry(sent.item, "because")
    j.equal((got["author"], got.get("in_reply_to")), ("origin", woke["data"]["entry_id"]),
            "the person sees the reply, tied to their chat")

    # The agent's own entries are not delivered back to it as work.
    phone.ok("person-reply", "--item-id", sent.item, "--text", "ok")
    _, seen = j.listen_until(agent, chat_line(sent.item, "ok"), "the second chat", *follow)
    j.check(all(l["data"]["delivery"]["acted"] for l in seen if l.get("data", {}).get("text") == "why?"),
            "an acknowledged chat comes back only as acted on, never as new work")

    # Chat after an answer carries the window notice.
    phone.ok("answer", "--item-id", sent.item, "--request-revision", "1", "--choice", "choice-1")
    phone.ok("person-reply", "--item-id", sent.item, "--text", "one more")
    after, _ = j.listen_until(agent, chat_line(sent.item, "one more"), "chat after the answer", *follow)
    j.check(after["data"]["chat_window"]["closes_at_ms"] and "Chat closes in" in after["data"]["notice"],
            "a chat after the answer says when Chat closes")
    j.equal(agent.ok("reply", "--item-id", sent.item, "--body", "noted")["kind"], "committed",
            "the agent can still reply inside the window")


    answered_chat(j, agent, phone)
    correlated(j, agent, phone)
    ending(j, agent, phone)


def answered_chat(j, agent, phone):
    """Every agent read of a sent message says when Chat closes."""
    sent = j.send(agent, "--reply")

    def listed():
        return next(m for m in agent.ok("messages", "--session", sent.session)["messages"]
                    if m["item_id"] == sent.item)

    chat = agent.ok("message-get", "--item-id", sent.item)["message"]["chat"]
    j.equal((chat["closed"], "closes_at_ms" in chat), (False, False), "an open message has no closing time")
    phone.ok("answer", "--item-id", sent.item, "--request-revision", "1", "--comment", "Done")
    got = agent.ok("message-get", "--item-id", sent.item)["message"]
    expected = {"closes_at_ms": got["terminal"]["at_ms"] + 600_000, "closed": False}
    j.equal(got["chat"], expected, "message-get says when Chat closes")
    j.equal(listed()["chat"], expected, "so does the message list")
    heard, _ = j.listen_until(agent, lambda l: l["kind"] == "message" and l["data"]["item_id"] == sent.item
                              and l["data"].get("terminal"), "the answered message", "--session", sent.session)
    j.equal(heard["data"]["chat"], expected, "and so does the feed")

    # Reading pending work marks it delivered, so this uses its own message.
    waiting = j.send(agent, "--reply")
    phone.ok("answer", "--item-id", waiting.item, "--request-revision", "1", "--comment", "Later")
    got = agent.ok("message-get", "--item-id", waiting.item)["message"]
    scope = ["--session", waiting.session]
    token = agent.ok("read", "--pending", "--prepare", *scope)["token"]
    pending = agent.lines("read", "--pending", "--resume", token, *scope)
    j.equal([l["data"]["chat"] for l in pending if l.get("kind") == "message"],
            [{"closes_at_ms": got["terminal"]["at_ms"] + 600_000, "closed": False}],
            "so does a pending-work baseline")


def correlated(j, agent, phone):
    """Changes that answer one Chat line."""
    def said(item, text):
        return phone.ok("person-reply", "--item-id", item, "--text", text)["response"]["entry"]["entry_id"]

    def sent_state(item):
        got = agent.ok("message-get", "--item-id", item)["message"]
        return got["revision"], got["message"]["title"], (got.get("terminal") or {}).get("state")

    def entries(item):
        return agent.ok("message-entries", "--item-id", item)["entries"]

    revised = j.send(agent, "--reply")
    asked = said(revised.item, "change it?")
    agent.ok("reply", "--item-id", revised.item, "--body", "no", "--in-reply-to", asked)
    refused = agent.refused("revise", "--item-id", revised.item, "--base-revision", "1", "--title", "Refused",
                            "--in-reply-to", asked)
    j.equal((refused.json["error"], sent_state(revised.item)), ("already_closed", (1, revised.title, None)),
            "a revision cannot answer a Chat already acted on")

    pulled = j.send(agent, "--reply")
    asked = said(pulled.item, "withdraw it?")
    before = entries(pulled.item)
    status, _ = j.device_request(j.agent("other"), "POST", f"/v2/agent/messages/{pulled.item}/retract",
                                 {"in_reply_to": asked})
    j.equal(status, 404, "another connection cannot retract in answer to this Chat")
    j.equal((sent_state(pulled.item)[2], entries(pulled.item)), (None, before), "and nothing changes")
    done = agent.ok("retract", "--item-id", pulled.item, "--in-reply-to", asked)["response"]
    delivery = done["entry"]["delivery"]
    j.equal((done["message"]["terminal"]["state"], done["entry"]["entry_id"], delivery["acted"],
             "outcome" in delivery), ("retracted", asked, True, False),
            "a retract answering Chat marks it acted on, not handed off")

    theirs = j.send(agent, "--reply")
    status, _ = j.device_request(j.agent("other"), "POST", f"/v2/agent/messages/{theirs.item}/retract", {})
    j.equal((status, sent_state(theirs.item)[2]), (200, "retracted"),
            "without naming a Chat, another connection of the account can retract")

    # Another connection of the same account may receipt a Chat; the receipt is
    # recorded on the conversation itself, for its own connection.
    shared = j.send(agent, "--reply")
    line = said(shared.item, "anyone?")
    status, other = j.device_request(j.agent("other"), "POST",
                                     f"/v2/agent/messages/{shared.item}/entries/{line}/receipt",
                                     {"outcome": "handed"})
    j.equal((status, other["status"], other["stage_outcome"]), (200, "recorded", "handed"),
            "another connection of the account can receipt this Chat")
    seen = next(e for e in entries(shared.item) if e["entry_id"] == line)["delivery"]
    j.equal((seen["delivered"], seen["outcome"]), (True, "handed"), "the conversation's own connection sees the Chat delivered and handed off")
    own = agent.ok("receipt", "--item-id", shared.item, "--entry-id", line, "--not-handed", "late")["response"]
    j.equal((own["status"], own["stage_outcome"]), ("superseded", "handed"),
            "the conversation's own connection finds that receipt already recorded")

    # Receipts for one Chat line: not handed, then rerouted, then too late to change.
    talk = j.send(agent, "--reply")
    line = said(talk.item, "are you there?")
    receipt = ["receipt", "--item-id", talk.item, "--entry-id", line]
    first = agent.ok(*receipt, "--not-handed", "no session")["response"]["entry"]["delivery"]
    j.equal((first["delivered"], first["outcome"]), (True, "not_handed"), "a Chat can be receipted as not handed")
    rescued = agent.ok(*receipt, "--rerouted")["response"]
    j.equal((rescued["status"], rescued["stage_outcome"]), ("recorded", "handed"), "a rerouted handoff replaces it")
    late = agent.ok(*receipt, "--not-handed", "too late")["response"]
    j.equal((late["status"], late["stage_outcome"]), ("superseded", "handed"), "and cannot be taken back")


def legacy_session_end(j, agent, session):
    result = agent.run("session", "end", "--session", session)
    if result.code == 0:
        j.equal((result.json["kind"], result.json["session_handle"]), ("committed", session),
                "an earlier Server's legacy success is reported unchanged")
    else:
        j.equal((result.json["kind"], result.json["status"], result.json["reason"]),
                ("refused", 403, "session_end_disabled"),
                "the CLI reports the Server's 403 legacy session-end refusal")
        message = ("Harklight no longer ends conversations. Nothing was closed: replies to your messages "
                   "will still reach you. To withdraw a message, retract or supersede it.")
        j.equal(result.json["message"], message, "the structured refusal carries the Server's message")
        j.check(message in result.err, "the CLI prints the Server's refusal message")
    return result


def ending(j, agent, phone):
    """The legacy session-end command leaves the request and history intact."""
    help_text = agent.run("--help").out
    j.check(not any(line.split()[:1] == ["session"] for line in help_text.splitlines()),
            "top-level help omits the legacy session command")
    sent = j.send(agent, "--reply")
    kept = j.send(agent, "--reply")
    availability = j.item(phone, sent.item)["availability"]
    status, _ = j.device_request(j.agent("other"), "POST", f"/v2/agent/sessions/{sent.session}/end", {})
    j.equal(status, 404, "another connection cannot end the session")
    for _ in range(2):
        ended = legacy_session_end(j, agent, sent.session)
    if ended.code != 0:
        j.equal(j.item(phone, sent.item)["availability"], availability,
                "the refusal leaves the originating conversation's availability unchanged")
    for item in (sent.item, kept.item):
        j.equal(agent.ok("message-entries", "--item-id", item)["entries"], [], "ending adds no history")
    got = agent.ok("message-get", "--item-id", sent.item)["message"]
    j.equal(got.get("terminal"), None, "the message stays open")
    j.equal(agent.ok("reply", "--item-id", sent.item, "--body", "after the end")["kind"], "committed",
            "and still takes a reply")


def window(j):
    # A short window is a start-up setting, so use another Server.
    name = j.extra_server("chat", "--chat-window-ms", "3000")
    if not j.server(name)["settings_read"].get("ATTENTION_SERVER_CHAT_WINDOW_MS"):
        raise DoesNotApply(f"Server {j.server(name)['version']} does not read ATTENTION_SERVER_CHAT_WINDOW_MS")
    agent, phone = j.agent(server=name), j.device(server=name)
    short = j.send(agent, "--choice", "Yes")
    phone.ok("answer", "--item-id", short.item, "--request-revision", "1", "--choice", "choice-1")
    closes = j.item(phone, short.item)["chat"]["closes_at_ms"]
    wait_until(lambda: time.time() * 1000 > closes + 500, "the Chat window to pass", deadline=30)
    shown = {"closes_at_ms": closes, "closed": True}
    got = agent.ok("message-get", "--item-id", short.item)["message"]
    j.equal((got["chat"], closes), (shown, got["terminal"]["at_ms"] + 3000),
            "the sender's read shows Chat closed, the window after the answer")
    listed = agent.ok("messages", "--session", short.session)["messages"]
    j.equal([m["chat"] for m in listed], [shown], "so does the message list")
    feed = agent.lines("read", "--session", short.session, "--snapshot")
    j.equal([l["data"]["chat"] for l in feed if l.get("kind") == "message"], [shown], "and the feed")
    j.equal(j.item(phone, short.item)["chat"]["closed"], True, "the person sees it closed")
    late = phone.refused("person-reply", "--item-id", short.item, "--text", "too late")
    j.equal(late.json["error"], "already_closed", "person chat is refused after the window")
    late = agent.refused("reply", "--item-id", short.item, "--body", "too late")
    j.check(late.json["error"] in ("already_closed", "chat_closed"), "agent chat is refused after the window")


JOURNEYS = [Journey("AG-05 chat round trip and delivery marks", ["chat"], run),
            Journey("AG-05b chat window closes", ["chat"], window)]
