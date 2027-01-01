# Apple TV: Select on a tab is no longer dropped

Issue: #3414

Pressing Select on a tab just as its page was being put up could do nothing:
the page held nothing to focus yet, and the remote stayed on the tab. The app
now has the system look again until the page takes focus, for at most two
seconds. It applies to every page under the native tab bar.

Checked in the simulator only. With the Live TV page held unfocusable for
0.7 s, the press was lost in every run before and in none after.
