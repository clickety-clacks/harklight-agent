"""AG-01c, AG-01d: connect an agent through web sign-in on a self-hosted Server."""
import http.client
import os
import ssl
import urllib.parse

from harness import Failed

from . import DoesNotApply, Journey

UNSUPPORTED = "doesn't support connecting agents through web sign-in"


def web_origin(server):
    """The Server's web address: the dashboard origin people open."""
    url = urllib.parse.urlsplit(server["web_url"])
    return f"{url.scheme}://{url.netloc}"


def post(server, url, headers, body):
    parts = urllib.parse.urlsplit(url)
    context = ssl.create_default_context(cafile=server["ca_file"])
    connection = http.client.HTTPSConnection(parts.hostname, parts.port, context=context, timeout=30)
    try:
        connection.request("POST", parts.path, body=body, headers=headers)
        response = connection.getresponse()
        response.read()
        return response.status, response.getheader("set-cookie")
    finally:
        connection.close()


def connect_as_person(j, server, url):
    """What the person does on the page: sign in, check the name, choose Connect."""
    origin = web_origin(server)
    link_file = j.path(f"browser-sign-in-{j.unique('link')}")
    j.fixture("owner", "browser-sign-in", "--output", link_file)
    with open(link_file) as f:
        link = f.read().strip()
    status, cookie = post(server, f"{origin}/sign-in",
                          {"origin": origin, "content-type": "text/plain"},
                          urllib.parse.urlsplit(link).fragment)
    if status != 204 or not cookie:
        raise Failed(f"browser sign-in returned {status}")
    status, _ = post(server, url,
                     {"origin": origin, "cookie": cookie.split(";")[0],
                      "content-type": "application/x-www-form-urlencoded"},
                     "decision=approve")
    j.equal(status, 200, "choosing Connect on the sign-in page is accepted")


def setup_args(server, account, *extra):
    return ["--account", account, "--ca-file", server["ca_file"], "setup",
            "--server", web_origin(server), "--browser", "link", "--json", *extra]


def web_sign_in(j):
    server = j.server()
    phone = j.device()
    computer = j.client(name="computer")
    os.makedirs(f"{j.home}/.claude")

    # Start, then interrupt before the person chooses Connect.
    label = j.unique("Claude Code on laptop")
    first = computer.stream(*setup_args(server, "claude-code", "--label", label))
    try:
        event = first.event(lambda e: e["event"] == "approval_required", "the sign-in link")
    except Failed:
        done = first.wait()
        if done.code == 5 and UNSUPPORTED in done.err:
            raise DoesNotApply(f"Server {server['version']} does not serve web sign-in for agents")
        raise
    url = event["url"]
    j.check(url.startswith(web_origin(server) + "/"), "the sign-in link is on the Server's web address")
    first.stop()
    j.check(os.path.isdir(f"{j.home}/.local/share/harklight-agent/accounts/claude-code/identity"),
            "the interrupted attempt is kept")

    # Plain setup on the same account continues the same attempt.
    resumed = computer.stream("--account", "claude-code", "setup", "--browser", "link", "--json")
    again = resumed.event(lambda e: e["event"] == "approval_required", "the sign-in link again")
    j.equal(again["url"], url, "plain setup continues the same sign-in with the same link")
    connect_as_person(j, server, url)
    finished = resumed.event(lambda e: e.get("event") == "enrollment", "the connection outcome")
    j.equal(finished["state"], "approved", "setup finishes after the person chooses Connect")
    j.equal(resumed.wait().code, 0, "setup exits successfully")
    j.check(os.path.exists(f"{j.home}/.claude/skills/harklight/SKILL.md"), "setup installs the skill")

    agent = computer.with_env(HARKLIGHT_ACCOUNT="claude-code")
    sent = j.send(agent, "--reply", sender=j.sender("web"))
    j.equal(j.item(phone, sent.item)["via"]["label"], label,
            "the person sees the connection under its --label")
    shown = computer.run("--account", "claude-code", "setup")
    j.check(shown.code == 0 and "Account name: claude-code" in shown.out,
            "setup on the connected account shows the connection")

    # Without --label the default name, from the app and the computer, applies.
    plain = computer.with_env(CLAUDECODE="", CODEX_THREAD_ID="", CODEX_CI="", HARKLIGHT_HARNESS="tightbeam")
    running = plain.stream(*setup_args(server, "default-name"))
    connect_as_person(j, server, running.event(lambda e: e["event"] == "approval_required", "the link")["url"])
    j.equal(running.wait().code, 0, "setup without --label connects")
    sent = j.send(plain.with_env(HARKLIGHT_ACCOUNT="default-name"), "--reply")
    j.check(j.item(phone, sent.item)["via"]["label"].startswith("Tightbeam on "),
            "without --label the connection is named for the app and computer")


def older_server(j):
    server = j.server()
    computer = j.client(name="computer")
    running = computer.stream(*setup_args(server, "claude-code", "--label", j.unique("Agent")))
    try:
        running.event(lambda e: e["event"] == "approval_required", "the sign-in link")
    except Failed:
        done = running.wait()
    else:
        running.stop()
        raise DoesNotApply(f"Server {server['version']} serves web sign-in for agents")
    j.equal(done.code, 5, "setup on a Server without web sign-in stops as unsupported")
    j.check(UNSUPPORTED in done.err and "Update the Server" in done.err,
            "and says to update the Server")
    j.check("invitation" not in done.text.lower(), "without mentioning invitations")
    j.check(not os.path.exists(f"{j.home}/.local/share/harklight-agent/accounts/claude-code/identity"),
            "nothing is left waiting")


JOURNEYS = [Journey("AG-01c web sign-in on a self-hosted Server", ["enroll"], web_sign_in),
            Journey("AG-01d web sign-in on a Server without it", ["enroll"], older_server)]
