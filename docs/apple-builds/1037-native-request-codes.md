# Diagnostic reports name a refused movie or Live TV start

**Status:** built — local iOS tests cover each refusal; no device run is claimed.

Issue: #1037

A report now says which part of the product a recorded request served (movie starts
read as `playback`, Live TV as `live_tv`) and, when the server refused it, the
server's typed error code from the closed list every client shares. A code the
app does not know reads `unlisted`, a refusal without one reads `untyped`, and
the server's sentence is never recorded. Live TV and shared-library starts were
not recorded at all before, nor were startup preparation and the wait for the
first playlist. Android records the same for its own start requests. Requests
made to a title that is already playing (playback control, shared status and
end, retaining output, ending a session) are still not recorded.
