"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");
const {startServer} = require("../../scripts/playback-lab");

test("a server that dies while starting fails at once, with its log", async (t) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "plurx-dead-server-"));
  t.after(() => fs.rmSync(directory, { recursive: true, force: true }));
  const server = path.join(directory, "plurxd");
  fs.writeFileSync(server, "#!/bin/sh\necho 'address in use' >&2\nexit 3\n", { mode: 0o755 });
  const started = Date.now();
  await assert.rejects(
    startServer({ server, startup_timeout_ms: 20_000 }, directory),
    /^Error: plurxd exited 3\naddress in use/,
  );
  assert.ok(Date.now() - started < 10_000, "waited for a server that was gone");
});
