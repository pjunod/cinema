# Diagnostic reports say why the server refused a start

**Status:** built — the request and wire tests cover it; no device run is claimed.

Issue: #1037

When the server refuses a start with `media_owner_transition`, a report now also
names which step failed, such as `store_unavailable` or `worker_unreachable`,
from a closed list every client shares. Before, every such refusal looked the
same and only the server's log could tell them apart. The cause comes from the
refusal's own response; an unknown value is dropped, and a server without it
leaves the report as it was.
