"""AG-05 Chat round trip and delivery marks, and the Chat window closing."""
import time

from harness import wait_until

from . import Journey, NotRun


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


def window(j):
    # A short window is a start-up setting, so use another Server.
    name = j.extra_server("chat", "--chat-window-ms", "3000")
    if not j.server(name)["settings_read"].get("ATTENTION_SERVER_CHAT_WINDOW_MS"):
        raise NotRun(f"Server {j.server(name)['version']} does not read ATTENTION_SERVER_CHAT_WINDOW_MS")
    agent, phone = j.agent(server=name), j.device(server=name)
    short = j.send(agent, "--choice", "Yes")
    phone.ok("answer", "--item-id", short.item, "--request-revision", "1", "--choice", "choice-1")
    closes = j.item(phone, short.item)["chat"]["closes_at_ms"]
    wait_until(lambda: time.time() * 1000 > closes + 500, "the Chat window to pass", deadline=30)
    late = phone.refused("person-reply", "--item-id", short.item, "--text", "too late")
    j.equal(late.json["error"], "already_closed", "person chat is refused after the window")
    late = agent.refused("reply", "--item-id", short.item, "--body", "too late")
    j.check(late.json["error"] in ("already_closed", "chat_closed"), "agent chat is refused after the window")


JOURNEYS = [Journey("AG-05 chat round trip and delivery marks", ["chat"], run),
            Journey("AG-05b chat window closes", ["chat"], window)]
