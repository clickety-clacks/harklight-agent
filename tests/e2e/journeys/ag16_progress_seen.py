"""AG-16 Progress is never bounced, Clear completed, and Seen versus Acknowledged.

The Server contract is harklight-server docs/progress-seen.md. Each journey
starts its own Server with the feature switched on, because it changes the
person's priority levels or needs the feature flag.
"""
import os

from . import Journey, NotRun

FLAG = ("--env", "ATTENTION_SERVER_PROGRESS_SEEN=1")
SPLIT = "2026-12-12"  # the API version that splits Seen from Acknowledged


def features(j, phone, server):
    status, me = j.device_request(phone, "GET", "/v2/me", server=server)
    j.equal(status, 200, "the person reads /v2/me")
    return me


def never_bounced(j):
    """Progress is never bounced, even when an FYI sent alongside it is."""
    name = j.extra_server("nobounce", *FLAG)
    agent, phone = j.agent("waiting", server=name), j.device("busy", server=name)
    status, got = j.device_request(phone, "GET", "/v2/settings", server=name)
    j.equal(status, 200, "the person reads their priority levels")
    levels = [{**level, "bounce_after_days": 1 / 86400} for level in got["settings"]["priority_levels"]]
    status, _ = j.device_request(phone, "PUT", "/v2/settings/priority-levels", {"levels": levels},
                                 headers={"if-match": j.response_headers["etag"]}, server=name)
    j.equal(status, 200, "the person shortens the bounce intervals to a second")

    running = j.send(agent, "--progress", "20", "--progress-stage", "run", kind="progress")
    finished = j.send(agent, "--progress", "100", "--progress-stage", "done", kind="progress",
                      session=running.session)
    fyi = j.send(agent, "--reply", session=running.session)
    j.listen_until(agent, lambda l: l["kind"] == "advisory" and l["data"]["item_id"] == fyi.item,
                   "the bounce advisory for the unopened request", "--session", running.session)
    for sent, label in ((running, "running"), (finished, "finished")):
        message = agent.ok("message-get", "--item-id", sent.item)["message"]
        bounces = [a for a in message.get("advisories", [])
                   if a.get("advisory_type") in ("unseen_interval_elapsed", "soft_bounce")]
        j.equal(bounces, [], f"a {label} Progress message is never bounced")
        j.check(j.item(phone, sent.item)["item_id"] == sent.item, f"the {label} bar stays in the inbox")


def clear_completed(j):
    """Clear completed dismisses the 100% bars of a displayed snapshot, row by row."""
    name = j.extra_server("clear", *FLAG)
    agent, phone, tablet = j.agent(server=name), j.device(server=name), j.device("tablet", server=name)
    if not features(j, phone, name)["features"].get("bulk_progress_dismissal"):
        raise NotRun("the Server under test does not advertise bulk_progress_dismissal")

    done = j.send(agent, "--progress", "100", "--progress-stage", "done", kind="progress")
    running = j.send(agent, "--progress", "30", "--progress-stage", "run", kind="progress", session=done.session)
    agent.ok("progress", "--session", done.session, "--request", running.item, "--percent", "40", "--stage", "run")
    fyi = j.send(agent, kind="fyi", session=done.session)
    rows = [(done.item, 1, "dismissed"), (running.item, 1, "stale"), (fyi.item, 1, "ineligible")]
    status, cleared = j.device_request(phone, "POST", "/v2/items/dismiss", {"items": [
        {"item_id": item, "request_revision": n} for item, n, _ in rows]}, server=name)
    j.equal(status, 200, "Clear completed is accepted")
    j.equal([r["outcome"] for r in cleared["results"]], [o for _, _, o in rows],
            "each row reports its own outcome: cleared, changed since displayed, not Progress")
    j.equal(j.item(tablet, done.item).get("progress_dismissed"), True,
            "the cleared bar is cleared on the person's other device too")
    j.check(not j.item(tablet, running.item).get("progress_dismissed"), "the changed bar is untouched")
    status, again = j.device_request(phone, "POST", "/v2/items/dismiss", {"items": [
        {"item_id": done.item, "request_revision": 1}]}, server=name)
    j.equal([r["outcome"] for r in again["results"]], ["already_dismissed"], "clearing again changes nothing")
    agent.ok("progress", "--session", done.session, "--request", done.item, "--percent", "90", "--stage", "redo")
    j.check(not j.item(tablet, done.item).get("progress_dismissed"), "the bar's next update brings it back")


def seen_split(j):
    """Seen (viewed) syncs across the person's devices and never reaches the agent;
    Acknowledged reaches the agent as before."""
    name = j.extra_server("seen", *FLAG)
    agent, phone, tablet = j.agent(server=name), j.device(server=name), j.device("tablet", server=name)
    new = {"harklight-api-version": SPLIT}
    status, me = j.device_request(phone, "GET", "/v2/me", headers=new, server=name)
    if (me.get("api") or {}).get("newest", "") < SPLIT:
        raise NotRun(f"the Server under test has no API version {SPLIT}")

    fyi = j.send(agent, kind="fyi")
    status, rev0 = j.device_request(tablet, "GET", "/v2/changes", headers=new, server=name)
    status, viewed = j.device_request(phone, "POST", f"/v2/items/{fyi.item}/seen",
                                      {"request_revision": 1}, headers=new, server=name)
    j.equal(status, 200, "the person marks the FYI Seen")
    j.equal((viewed["item"]["seen"], viewed["item"]["acknowledged"]), (True, False),
            "Seen is recorded and is not an acknowledgement")
    status, feed = j.device_request(tablet, "GET", f"/v2/changes?after={rev0['rev']}", headers=new, server=name)
    synced = [c["data"] for c in feed["changes"] if c["kind"] == "item" and c["data"]["item_id"] == fyi.item]
    j.check(synced and synced[-1]["seen"] is True, "the other device receives Seen through its feed")

    message = agent.ok("message-get", "--item-id", fyi.item)["message"]
    # A CLI pinned at the split reads the checkmark as acknowledged; an older
    # CLI reads it as seen. Either way the viewed state never reaches agents.
    checkmark = message.get("acknowledged", message.get("seen"))
    j.equal((checkmark, message.get("terminal")), (False, None),
            "the agent is not told about Seen")
    if "acknowledged" in message:
        j.check("seen" not in message, "the agent's message has no viewed member")

    status, old = j.device_request(tablet, "GET", f"/v2/items/{fyi.item}", server=name)
    j.equal(old["item"]["seen"], False, "a client on today's version still reads seen as acknowledged")

    agent.lines("read", "--session", fyi.session)
    status, _ = j.device_request(phone, "POST", f"/v2/items/{fyi.item}/acknowledge", {},
                                 headers=new, server=name)
    j.equal(status, 200, "the person acknowledges the FYI")
    j.listen_until(agent, lambda l: l["data"]["item_id"] == fyi.item
                   and l["data"].get("acknowledged", l["data"].get("seen")),
                   "the agent is told about the acknowledgement as before", "--session", fyi.session)

    bar = j.send(agent, "--progress", "10", "--progress-stage", "run", kind="progress", session=fyi.session)
    status, _ = j.device_request(phone, "POST", "/v2/items/seen",
                                 {"items": [{"item_id": bar.item, "request_revision": 1}]},
                                 headers=new, server=name)
    agent.ok("progress", "--session", fyi.session, "--request", bar.item, "--percent", "20", "--stage", "run")
    status, now = j.device_request(tablet, "GET", f"/v2/items/{bar.item}", headers=new, server=name)
    j.equal(now["item"]["seen"], False, "a Progress update makes the bar unseen again")


def previous_agent(j):
    """A previous Agent still receives the checkmark in its original vocabulary."""
    binary = os.environ.get("HARKLIGHT_E2E_PREVIOUS_AGENT")
    if not binary:
        raise NotRun("needs HARKLIGHT_E2E_PREVIOUS_AGENT")
    name = j.extra_server("seen-previous-agent", *FLAG)
    agent, phone = j.agent(server=name, binary=binary), j.device(server=name)
    headers = {"harklight-api-version": SPLIT}
    _, me = j.device_request(phone, "GET", "/v2/me", headers=headers, server=name)
    if (me.get("api") or {}).get("newest", "") < SPLIT:
        raise NotRun(f"the Server under test has no API version {SPLIT}")

    # The moving previous release may already speak Acknowledged. Keep its
    # native compatibility check, then explicitly exercise the supported old
    # API vocabulary through the existing per-client environment override.
    native_version = agent.ok("capabilities", "--local")["api_version"]
    for client, checkmark, label in (
        (agent, "acknowledged" if native_version >= SPLIT else "seen", "previous Agent native API"),
        (agent.with_env(HARKLIGHT_API_VERSION="2026-12-11"), "seen", "previous Agent explicit legacy API"),
    ):
        fyi = j.send(client, kind="fyi")
        status, _ = j.device_request(phone, "POST", f"/v2/items/{fyi.item}/seen",
                                     {"request_revision": 1}, headers=headers, server=name)
        j.equal(status, 200, f"{label}: the person views the FYI")
        message = client.ok("message-get", "--item-id", fyi.item)["message"]
        j.equal((message[checkmark], message.get("terminal")), (False, None),
                f"{label}: viewing does not notify the Agent")
        other = "seen" if checkmark == "acknowledged" else "acknowledged"
        j.check(other not in message, f"{label}: only the declared checkmark vocabulary is present")
        client.lines("read", "--session", fyi.session)
        status, _ = j.device_request(phone, "POST", f"/v2/items/{fyi.item}/acknowledge", {},
                                     headers=headers, server=name)
        j.equal(status, 200, f"{label}: the person acknowledges the FYI")
        j.listen_until(client, lambda line: line["data"]["item_id"] == fyi.item
                       and line["data"].get(checkmark),
                       f"{label}: the Agent receives the checkmark", "--session", fyi.session)


JOURNEYS = [
    Journey("AG-16a Progress is never bounced", ["fyi-progress", "focus-priority"], never_bounced),
    Journey("AG-16b Clear completed", ["fyi-progress", "inbox"], clear_completed),
    Journey("AG-16c Seen and Acknowledged", ["inbox", "answer", "feed"], seen_split),
    Journey("AG-16d Previous Agent retains Seen checkmark", ["inbox", "answer", "feed"], previous_agent),
]
