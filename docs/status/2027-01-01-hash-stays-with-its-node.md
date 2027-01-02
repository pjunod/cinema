- **2027-01-01 · A part-read film waits for the node that read it:** owner
  Claude (E-043F4849A2). A whole-file digest is read in turns, and the place it
  stopped at is a file on one node. Any node could take the next turn, so two
  films took 93 of 471 sampled minutes on one storage domain, about 68 of them
  on nodes that did not finish the digest. Between turns the film is now left
  for up to six hours to the node that got furthest (at least 1 GiB), and that node resumes it
  before its other background work. Next: land, then measure a night of
  hashing again.
