"""AG-08b sends Focus URL shows from the CLI and local MCP."""
from contextlib import closing
import json
import time
import uuid

from . import Journey
from .ag10_mcp import Session
from harness import DEADLINE, Failed


URL_SHOW_VERSION = "2026-12-13"
URL_SHOW_FLAG = "ATTENTION_SERVER_FOCUS_URL_SHOW"
URL = "https://example.com/path?q=one%20two#details"


def receive_show(j, feed):
    event = None
    deadline = time.monotonic() + DEADLINE
    while time.monotonic() < deadline:
        line = feed.readline().decode("utf-8").rstrip("\r\n")
        if not line and feed.isclosed():
            break
        j.log(f"  | {line}")
        if line.startswith("event: "):
            event = line.removeprefix("event: ")
        elif event == "show" and line.startswith("data: "):
            return json.loads(line.removeprefix("data: "))
    raise Failed("the device's feed did not deliver a Show event")


def run(j):
    bare = j.client()
    for args in (("--item-id", "item"), ("--chat",)):
        conflict = bare.refused("show", "--url", URL, *args)
        j.check("cannot be used with" in conflict.err and args[0] in conflict.err,
                f"the CLI rejects --url with {args[0]} before connecting")

    phone = j.device()
    status, me = j.device_request(phone, "GET", "/v2/me")
    j.equal(status, 200, "the device can read the Server's API versions")
    if me.get("api", {}).get("newest", "") < URL_SHOW_VERSION:
        refused = j.agent().refused("show", "--url", URL)
        j.equal(refused.json["kind"], "refused", "an earlier Server refuses the URL show")
        j.check("This Server does not support URL shows." in refused.err,
                "the CLI explains the earlier Server's refusal")
        return

    server = "main"
    if j.server()["settings"].get(URL_SHOW_FLAG) != "1":
        # The API date is available on the default-off Server. Use a separate
        # instance so this journey also works with that package as main.
        server = j.extra_server("url-show", "--env", f"{URL_SHOW_FLAG}=1")
        phone = j.device(server=server)
    agent = j.agent(server=server)

    old = {"Harklight-Api-Version": "2026-12-12"}
    new = {"Harklight-Api-Version": URL_SHOW_VERSION}
    focus = {"screen": "inbox", "ttl_s": 120}
    status, _ = j.device_request(phone, "PUT", "/v2/devices/me/focus", focus, old, server=server)
    j.equal(status, 200, "the older client can report focus")
    viewing = [client for client in agent.ok("focus")["clients"]
               if client["device_name"] == f"e2e {phone.identity_name}"]
    j.equal(len(viewing), 1, "the agent sees the focused device")
    device = viewing[0]
    refused = agent.exits(5, "show", "--url", URL, "--device-id", device["device_id"])
    j.equal((refused.json["error"], refused.json["reason"], refused.json["field"]),
            ("unsupported", "url_show_unsupported", "target"),
            "the CLI preserves the Server's refusal for an older receiving client")
    message = "The selected device cannot show URLs. Update Harklight on that device."
    j.equal(refused.json["message"], message, "the CLI preserves the Server's message in JSON")
    j.check(message in refused.err, "the CLI displays the Server's message")

    status, _ = j.device_request(phone, "PUT", "/v2/devices/me/focus", focus, new, server=server)
    j.equal(status, 200, "the updated client can report focus")
    mcp = Session(j, agent, "show-url")
    mcp.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                               "clientInfo": {"name": "e2e", "version": "1"}})
    mcp.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
    tools = mcp.request("tools/list")["result"]["tools"]
    show = next(tool for tool in tools if tool["name"] == "show")
    j.equal(show["inputSchema"]["properties"]["url"]["type"], "string",
            "local MCP advertises the vendored URL input")
    with closing(j.device_connection(phone, server=server)) as connection:
        connection.request("GET", "/v2/changes", headers={**new, "Accept": "text/event-stream"})
        with connection.getresponse() as feed:
            j.equal(feed.status, 200, "the updated client's feed is connected")
            op_id = str(uuid.uuid4())
            args = ("show", "--url", URL, "--device-id", device["device_id"], "--op-id", op_id)
            cli = agent.ok(*args)
            j.equal(cli["kind"], "committed", "the CLI commits the URL show")
            j.equal(cli["op_id"], op_id, "the CLI uses the supplied operation ID")
            assert_show(j, feed, cli["response"], device, URL)
            j.equal(agent.ok(*args)["response"], cli["response"],
                    "repeating the operation ID returns the same receipt")

            other_url = "mailto:someone@example.com"
            mcp_result = mcp.ok("show", url=other_url, device_name=device["device_name"])
            assert_show(j, feed, mcp_result, device, other_url)


def assert_show(j, feed, receipt, device, url):
    j.equal(receipt["state"], "sent", "the connected feed accepted the URL show")
    event = receive_show(j, feed)
    j.equal((event["show_id"], event["device_id"], event["target"], event["url"]),
            (receipt["show_id"], device["device_id"], "url", url),
            "the feed receives the exact URL for the chosen device")
    j.check("item_id" not in event, "the URL show references no item")


JOURNEYS = [Journey("AG-08b Focus URL shows", ["focus-priority", "feed", "mcp"], run)]
