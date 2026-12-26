# Binge plans on iPhone, iPad and Apple TV

Issue: #2553

**Status:** built and simulator-tested; physical device acceptance and the
owner's copy pass pending.

A show page and its regular season pages carry the binge strip: start a binge,
accept or decline an invitation, ask to join (or join at once a plan the owner
opened), pick up after a pause, leave, end
a plan, and take back an invitation you sent. Each episode row shows the plan's
state for that episode as a badge with a symbol, and an episode page offers Skip
(in the More panel on Apple TV). The start and join cards open as a sheet on
iPhone and iPad and as a remote-owned panel on Apple TV, with focus moved in and
returned to the control that opened them. Home gains a Binging rail after Next
Up, which also offers each plan the owner opened as an Open to join card. At the end of an episode the player shows an Up next card for every show:
a 10-second countdown when autoplay is on, or why the next episode is not ready
yet. An episode the plan is still fetching is named before it is in the library,
and the card becomes playable when it lands. The screens follow the shared fixtures and provisional copy in
`tests/contracts/binge/`, which the web client uses too. No device deployment
is claimed by this note.
