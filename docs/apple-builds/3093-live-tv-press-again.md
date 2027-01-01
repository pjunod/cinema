# Press a Live TV channel again as soon as it fails

Issue: #3093

A channel that failed to start could ignore a second press until the server had
released its tuner. It now starts again on the first press.
