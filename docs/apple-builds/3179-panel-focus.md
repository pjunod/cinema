# Apple TV: an options panel keeps focus when a press lands as it opens

Issue: #3179

Pressing the remote about 0.4 s after opening an options panel could leave
focus on the page behind it: the panel was on screen, but the remote drove the
covered page. The shared panel cover now takes focus back in that case. The
journey `testRuleOptionsTakeFocusFromAPressMadeWhileTheyOpen` covers it with
the recording rule's options. Verified in the tvOS 27.2 simulator only.
