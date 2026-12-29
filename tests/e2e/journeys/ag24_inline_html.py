"""AG-24 Inline HTML on messages through the real CLI, including older Servers."""
from . import Journey

PAGE = '<style>b{color:red}</style><b>Héllo ☃</b>\n<script>1 < 2 && "x"</script>\n'


def run(j):
    agent = j.agent()
    sender = j.sender()
    supported = agent.ok("capabilities").get("features", {}).get("message_html") is True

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

    from_file = j.send(agent, "--html-file", j.path("send.html", PAGE.encode()), kind="request", sender=sender)
    j.equal(read(from_file.item)["message"]["html"], PAGE, "send --html-file sends the file verbatim")

    missing = agent.run("send", "--session", "new", "--sender-id", sender, "--title", "x", "--type", "fyi",
                        "--html-file", j.path("absent.html"))
    j.check(missing.code != 0, "an unreadable --html-file is refused")


JOURNEYS = [Journey("AG-24 Inline HTML and older-Server warning", ["send"], run)]
