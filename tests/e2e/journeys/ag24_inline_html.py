"""AG-24 Inline HTML on messages through the real CLI, including older Servers, and the
skill guidance that tells agents when to use it."""
import http.client
import json
import ssl
import urllib.parse

from . import DoesNotApply, Journey
from .ag01c_web_sign_in import web_origin
from .ag13_progress_reminders import send_progress

PAGE = '<style>b{color:red}</style><b>Héllo ☃</b>\n<script>1 < 2 && "x"</script>\n'

# What every agent is told about when to reach for inline HTML, and that title and body stay meaningful.
WHEN_TO_USE = "Use inline HTML whenever a visual depiction communicates best"
FALLBACK = "Always keep `title`\nand `body` meaningful"
# The first Server release whose served skill carries WHEN_TO_USE.
SERVED_GUIDANCE_SINCE = (0, 2, 108)


def served_core(server):
    """The shared skill text the Server serves to agents at /agent-skills/core.md."""
    parts = urllib.parse.urlsplit(web_origin(server))
    context = ssl.create_default_context(cafile=server["ca_file"])
    connection = http.client.HTTPSConnection(parts.hostname, parts.port, context=context, timeout=30)
    try:
        connection.request("GET", "/agent-skills/core.md")
        response = connection.getresponse()
        return response.status, response.read().decode()
    finally:
        connection.close()


def guidance(j, agent):
    """Before sending, an agent reads its skill: it says when to use inline HTML and to keep the fallback."""
    for harness in ("claude-code", "codex", "pi", "antigravity", "tightbeam"):
        skill = agent.run("skill", "--harness", harness)
        j.equal(skill.code, 0, f"the {harness} skill exports")
        j.check(WHEN_TO_USE in skill.out, f"the {harness} skill says to use inline HTML when a visual communicates best")
        j.check(FALLBACK in skill.out, f"the {harness} skill says to keep title and body meaningful")
    server = j.server()
    if tuple(int(n) for n in server["version"].split(".")[:3]) >= SERVED_GUIDANCE_SINCE:
        status, core = served_core(server)
        j.equal(status, 200, "the Server serves its shared agent skill")
        j.check(WHEN_TO_USE in core, "the served skill says to use inline HTML when a visual communicates best")
        j.check(FALLBACK in core, "the served skill says to keep title and body meaningful")


def run(j):
    agent = j.agent()
    sender = j.sender()
    supported = agent.ok("capabilities").get("features", {}).get("message_html") is True
    guidance(j, agent)

    def read(item):
        return agent.ok("message-get", "--item-id", item)["message"]

    conflict = agent.run("send", "--session", "new", "--sender-id", sender, "--title", "x", "--type", "fyi",
                         "--html", "<b>a</b>", "--html-file", j.path("conflict.html", "<b>b</b>"))
    j.check(conflict.code != 0, "--html and --html-file are mutually exclusive")

    if not supported:
        title = j.unique("No HTML here")
        result = agent.run("send", "--session", "new", "--sender-id", sender, "--title", title,
                           "--type", "fyi", "--body", "plain body", "--html", PAGE)
        j.equal(result.code, 0, "an older Server still gets the title and body")
        j.check("will not keep it" in result.err, "the CLI warns that the Server will not keep the HTML")
        return

    sent = j.send(agent, "--body", "fallback body", "--html", PAGE, kind="fyi", sender=sender)
    j.equal(read(sent.item)["message"]["html"], PAGE, "send stores the HTML exactly as given")
    j.equal(read(sent.item)["message"]["body"], "fallback body", "body stays as the fallback")
    j.equal(next(m for m in agent.ok("messages", "--sender", sender)["messages"]
                 if m["item_id"] == sent.item)["message"]["html"], PAGE, "message list carries html")

    # Revise without either option keeps the stored HTML.
    agent.ok("revise", "--item-id", sent.item, "--base-revision", str(read(sent.item)["revision"]),
             "--title", sent.title, "--body", "edited body")
    j.equal(read(sent.item)["message"]["html"], PAGE, "revise without --html keeps the stored HTML")

    # --html-file is read as UTF-8 and sent verbatim; it can be the only change.
    replacement = "<p>from a file ☃</p>\r\n  \n"
    agent.ok("revise", "--item-id", sent.item, "--base-revision", str(read(sent.item)["revision"]),
             "--html-file", j.path("page.html", replacement.encode()))
    j.equal(read(sent.item)["message"]["html"], replacement, "revise --html-file replaces the HTML verbatim")
    j.equal(read(sent.item)["message"]["title"], sent.title, "an HTML-only revise keeps the title")

    revision = read(sent.item)["revision"]
    agent.ok("revise", "--item-id", sent.item, "--base-revision", str(revision), "--memento", "m")
    j.equal(read(sent.item)["message"]["html"], replacement, "a memento-only revise keeps the HTML")

    agent.ok("revise", "--item-id", sent.item, "--base-revision", str(read(sent.item)["revision"]),
             "--clear-html")
    j.check("html" not in read(sent.item)["message"], "revise --clear-html removes the stored HTML")

    from_file = j.send(agent, "--reply", "--html-file", j.path("send.html", PAGE.encode()), kind="request",
                       sender=sender)
    j.equal(read(from_file.item)["message"]["html"], PAGE, "send --html-file sends the file verbatim")

    missing = agent.run("send", "--session", "new", "--sender-id", sender, "--title", "x", "--type", "fyi",
                        "--html-file", j.path("absent.html"))
    j.check(missing.code != 0, "an unreadable --html-file is refused")


def person_and_history(j):
    """What the person and the agent read at each revision: html kept, replaced and cleared,
    each a visible revision, with every revision keeping its own HTML and body as the fallback."""
    agent = j.agent()
    if agent.ok("capabilities").get("features", {}).get("message_html") is not True:
        raise DoesNotApply("Server does not advertise message_html")
    person = j.device()
    new = "<h1>Second ☃</h1><script>document.title = 'x'</script>"

    sent = j.send(agent, "--body", "fallback body", "--html", PAGE, kind="fyi")
    item = sent.item

    def both(revision, html, body, label):
        mine = agent.ok("message-get", "--item-id", item)["message"]
        theirs = j.item(person, item)
        j.equal((mine["revision"], theirs["request_revision"]), (revision, revision),
                f"agent and person are at revision {revision}: {label}")
        for who, message in (("agent", mine["message"]), ("person", theirs["message"])):
            j.equal(message.get("html"), html, f"{who} reads the HTML: {label}")
            j.equal("html" in message, html is not None, f"{who} sees html present exactly when set: {label}")
            j.equal((message["title"], message.get("body")), (sent.title, body),
                    f"{who} keeps title and body as the fallback: {label}")

    def revise(*args):
        base = agent.ok("message-get", "--item-id", item)["message"]["revision"]
        agent.ok("revise", "--item-id", item, "--base-revision", str(base), *args)

    both(1, PAGE, "fallback body", "sent with html")
    revise("--title", sent.title, "--body", "edited body")
    both(2, PAGE, "edited body", "a body-only revise keeps the HTML")
    revise("--html", new)
    both(3, new, "edited body", "an HTML-only revise replaces it as a new revision")
    revise("--clear-html")
    both(4, None, "edited body", "revise --clear-html clears it as a new revision")

    for revision, html in ((1, PAGE), (2, PAGE), (3, new), (4, None)):
        mine = agent.ok("message-get", "--item-id", item, "--revision", str(revision))["revision"]["message"]
        status, theirs = j.device_request(person, "GET", f"/v2/items/{item}/revisions/{revision}")
        j.equal(status, 200, f"the person reads revision {revision}")
        for who, message in (("agent", mine), ("person", theirs["revision"]["message"])):
            j.equal(message.get("html"), html, f"{who} history: revision {revision} keeps its own HTML")
            j.equal("html" in message, html is not None, f"{who} history: html absent on revision {revision} "
                                                         "exactly when it had none")

    bad = j.path("bad.json", json.dumps({"title": sent.title, "message_type": "fyi",
                                         "created_at": 1796000000000, "html": 5}))
    base = agent.ok("message-get", "--item-id", item)["message"]["revision"]
    refused = agent.refused("revise", "--item-id", item, "--base-revision", str(base), "--message-json", bad)
    j.check("message.html" in refused.text, "a non-string html is refused naming message.html")

    plain = j.send(agent, "--body", "no html", "--reply", kind="request")
    j.check("html" not in j.item(person, plain.item)["message"], "a message sent without html has none")

    progress = send_progress(j, agent, "--html", PAGE)
    for who, message in (("agent", agent.ok("message-get", "--item-id", progress["item_id"])["message"]["message"]),
                         ("person", j.item(person, progress["item_id"])["message"])):
        j.equal(message.get("html"), PAGE, f"{who} reads html on a Progress message")
    agent.ok("progress", "--session", progress["session_handle"], "--request", progress["item_id"],
             "--percent", "70", "--stage", "verify")
    for who, message in (("agent", agent.ok("message-get", "--item-id", progress["item_id"])["message"]["message"]),
                         ("person", j.item(person, progress["item_id"])["message"])):
        j.equal(message.get("html"), PAGE, f"{who} still reads it after a Progress update")
        j.equal(message["progress"]["percent"], 70, f"{who} reads the updated Progress")


JOURNEYS = [Journey("AG-24 Inline HTML and older-Server warning", ["send"], run),
            Journey("AG-24b Inline HTML read by the person, revised and kept per revision", ["send"],
                    person_and_history)]
