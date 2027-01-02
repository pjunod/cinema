- **2026-12-31 · Apple TV journey reuse per change:** owner Claude
  (E-B9B6EBC144). Built: files no Apple TV target builds, iPhone-only Swift,
  comments, unrelated `Makefile` rules and new journey names no longer discard
  earlier passes, and a change inside one journey class reruns that class.
  Shared app code still reruns every journey; mapping it was measured and
  rejected. Next: land. Rules and evidence:
  [NATIVE-CI-RECEIPTS.md](../ci/NATIVE-CI-RECEIPTS.md#what-makes-one-journey-due-again).
