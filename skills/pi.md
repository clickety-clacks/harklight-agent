## Pi replies

Run `harklight-agent setup --account pi` to connect Pi and install its reply
extension. Pi loads the extension when starting or reopening a session. Send
from the shell in the saved Pi session that should receive the reply. The
service delivers replies and Chat through the extension while the session is
open, and can resume that same saved session when it is closed.

If Pi is open without the extension, delivery waits until the extension loads
or the service can establish the session has closed. If the service is resuming
a closed conversation, let it finish before reopening that session. Use
`harklight-agent --account pi read --session <handle>` to catch up when
automatic delivery is unavailable.
