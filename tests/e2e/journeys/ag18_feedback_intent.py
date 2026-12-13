"""AG-18 Anonymous feedback and intent through the real CLI and stdio MCP."""
import http.client
import json
from html.parser import HTMLParser
from pathlib import Path
import ssl
import urllib.parse

from . import Journey
from .ag01c_web_sign_in import post, web_origin
from .ag10_mcp import Session


class Rows(HTMLParser):
    def __init__(self, html):
        super().__init__()
        self.rows, self.row, self.cell = [], None, None
        self.feed(html)

    def handle_starttag(self, tag, attrs):
        if tag == "tr":
            self.row = []
        if tag == "td":
            self.cell = ""

    def handle_data(self, text):
        if self.cell is not None:
            self.cell += text

    def handle_endtag(self, tag):
        if tag == "td":
            self.row.append(self.cell)
            self.cell = None
        if tag == "tr" and self.row:
            self.rows.append(self.row)
            self.row = None


def run(j):
    agent = j.agent()
    supported = agent.ok("capabilities").get("features", {}).get("feedback") is True
    mcp = Session(j, agent, "feedback")
    mcp.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                               "clientInfo": {"name": "e2e", "version": "1"}})
    tools = mcp.request("tools/list")["result"]["tools"]
    j.check(all("intent" in tool["inputSchema"]["properties"] for tool in tools),
            "every MCP tool describes optional intent")
    if not supported:
        agent.ok("capabilities", "--intent", "Older Servers ignore intent ☃\n100%")
        result = agent.run("send-feedback", "--feedback", "Help was confusing")
        j.check(result.code != 0 and "Server does not support feedback" in result.text,
                "older Server feedback refusal is explicit")
        j.check("Server does not support feedback" in mcp.error("send_feedback", feedback="Help"),
                "MCP carries the older Server refusal")
        return

    send_intent = j.unique("Send intent ☃%")
    j.send(agent, "--intent", send_intent, kind="fyi")
    before = agent.ok("messages")
    feedback = j.unique("Feedback ☃ 100%\n  preserve spaces  ")
    intent = j.unique("Intent ☃ 100%\n  preserve spaces  ")
    j.equal(agent.ok("send-feedback", "--feedback", feedback, "--intent", intent),
            {"acknowledged": True}, "CLI feedback returns only acknowledgement")
    mcp_feedback, mcp_intent = j.unique("MCP feedback"), j.unique("MCP intent\n☃%")
    j.equal(mcp.ok("send_feedback", feedback=mcp_feedback, intent=mcp_intent),
            {"acknowledged": True}, "MCP feedback passes through")
    mcp.ok("capabilities", intent="")
    mcp.ok("send_feedback", feedback="")
    j.equal(agent.ok("messages"), before, "feedback and intent create no message or feed revision")

    # Inspect the owner dashboard as its signed-in administrator.
    server = j.server()
    origin = web_origin(server)
    link_path = j.path("admin-sign-in")
    j.fixture("owner", "browser-sign-in", "--output", link_path)
    link = Path(link_path).read_text().strip()
    status, cookie = post(server, f"{origin}/sign-in",
                          {"origin": origin, "content-type": "text/plain"},
                          urllib.parse.urlsplit(link).fragment)
    j.equal(status, 204, "owner signs in")
    parts = urllib.parse.urlsplit(origin)

    def rows(kind):
        conn = http.client.HTTPSConnection(parts.hostname, parts.port,
                 context=ssl.create_default_context(cafile=server["ca_file"]), timeout=30)
        try:
            conn.request("GET", f"/admin/agent-logs/{kind}", headers={"cookie": cookie.split(";")[0]})
            response = conn.getresponse()
            j.equal(response.status, 200, "administrator reads the separate log")
            return Rows(response.read().decode()).rows
        finally:
            conn.close()

    feedback_rows, intent_rows = rows("feedback"), rows("intent")
    for records, tool, text in ((feedback_rows, "send-feedback", feedback),
                                (intent_rows, "send-feedback", intent),
                                (feedback_rows, "send_feedback", mcp_feedback),
                                (intent_rows, "send_feedback", mcp_intent),
                                (intent_rows, "capabilities", ""),
                                (intent_rows, "send", send_intent),
                                (feedback_rows, "send_feedback", "")):
        matches = [row for row in records if row[-2:] == [tool, text]]
        j.check(bool(matches), "admin sees verbatim text and original CLI/MCP action")
        for row in matches:
            j.equal(len(row), 3, "anonymous entry contains only time, action and text")
            j.check(int(row[0]) > 0, "entry has a normal timestamp")

    for identity in (agent, j.device()):
        for kind in ("feedback", "intent"):
            status, _ = j.device_request(identity, "GET", f"/v2/agent-logs/{kind}")
            j.check(status != 200, "agent/person API cannot read logs")


JOURNEYS = [Journey("AG-18 anonymous feedback and intent", ["mcp", "send"], run)]
