# Report the audio route and reopen when it changes on Apple devices

**Status:** built

Issue: #2289

Apple clients now tell the server which audio formats the current output route decodes, and whether it renders object audio, instead of guessing from an HDMI port. When the output changes (for example AirPods to the TV, or the TV to a soundbar), playback is replaced with a session made for the new route, keeping the position and the selected tracks. The playback info panel shows the audio the server delivered and the device's current audio output.
