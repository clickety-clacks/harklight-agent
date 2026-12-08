"""N-01 A push reaches the phone's address.

The Server sends through its push relay setting to a sink that stands in for the
relay and Apple. What Apple's payload looks like is the relay's part and is not
covered here.
"""
import json

from harness import wait_until
from push_sink import Sink

from . import Journey



def run(j):
    j.stands_in.append("apns")
    sink = Sink()
    j.proxies.append(sink)  # closed with the journey
    name = j.extra_server("push", "--env", f"ATTENTION_SERVER_PUSH_RELAY_URL={sink.url}")
    agent, person = j.agent("pushing", server=name), j.device("answering", server=name)
    tokens = []

    # After one push a phone's later ones are gathered for some minutes, so each
    # case here is a newly registered phone, which hears at once.
    def phone():
        device = j.device("ringing", server=name)
        token = f"{len(tokens) + 1:064x}"
        tokens.append(token)
        status, _ = j.device_request(device, "PUT", "/v2/devices/me/push",
                                     {"token": token, "environment": "sandbox", "revision": 1}, server=name)
        j.equal(status, 200, "a phone registers its push address")
        return device, token

    def pushed(token, what):
        first = wait_until(lambda: sink.to(token), what)[0]
        j.log(f"push: {json.dumps(first)}")
        return first

    def shape(push):
        return (push["environment"], push["kind"], push.get("sound"), push.get("interruption_level"))

    ringing = ("sandbox", "alert", "default", None)

    # A new phone's push covers everything waiting, so these run while little is.
    settled = j.send(agent, "--reply")
    _, token = phone()
    person.ok("answer", "--item-id", settled.item, "--request-revision", "1", "--comment", "yes")
    push = pushed(token, "the push after a request is answered")
    j.equal((shape(push), push.get("badge")), (("sandbox", "background", None, None), 0),
            "answering elsewhere updates the count without ringing")

    _, token = phone()
    quiet = j.send(agent, kind="fyi")
    j.equal(shape(pushed(token, "the push for an ordinary FYI")), ("sandbox", "alert", None, "passive"),
            "an ordinary FYI arrives without a sound")

    _, token = phone()
    sent = j.send(agent, "--reply")
    push = pushed(token, "the push for a request")
    j.equal((shape(push), push.get("badge")), (ringing, 2),
            "a request rings the registered address, with the count of what is waiting")

    chat_phone, token = phone()
    agent.ok("reply", "--item-id", sent.item, "--body", "are you there")
    j.equal(shape(pushed(token, "the push for the agent's chat")), ringing, "the agent's chat rings")

    _, token = phone()
    urgent = j.send(agent, "--importance", "high", kind="fyi")
    j.equal(shape(pushed(token, "the push for an important FYI")), ringing, "an important FYI rings")

    everything = json.dumps(sink.pushes)
    j.check(not any(text in everything for text in (sent.title, quiet.title, urgent.title, "are you there")),
            "no push carries a title or message text")

    status, _ = j.device_request(chat_phone, "DELETE", "/v2/devices/me/push", server=name)
    j.equal(status, 200, "a phone removes its push address")


JOURNEYS = [Journey("N-01 a push reaches the phone's address", ["push"], run)]
