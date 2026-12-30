# Keep surround decoding available on stereo Apple routes

**Status:** built

Issue: #2608

On iPhone, iPad and Apple TV, Cinema now reports that it can decode up to
six channels of AC-3 and two of MP3 independently of the connected output.
A server converting a soundtrack can send 5.1 AC-3 for local downmix even
on headphones. The output remains stereo. The paired encoded video fallback
still uses AAC.
