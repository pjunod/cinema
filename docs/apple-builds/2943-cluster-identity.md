# Sign in to the server, not to one of its nodes

Issue: #2943

A Cinema server that runs on several machines is now one row in the server
picker on iPhone, iPad and Apple TV, and one saved server afterwards. If the
machine you were using goes away, the app checks that another one belongs to
the same server and carries on there without asking you to sign in again;
anything it was only reading is retried, and a change you made is never sent
twice. A stream that is already open keeps its own recovery. When the server
is set to show its nodes, a row also offers **Choose a node**, which keeps this
device on that one machine; choosing the server itself goes back to using any
of them.
