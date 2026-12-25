# Container native root kit (opt-in)

Lets a containerized plurxd run each finite producer in its own cgroup, with
limits the kernel enforces. **No default install uses it, it is unproven on
real hardware, and it loosens two container boundaries.** Installing it turns
indexed routing on, after which the host must not run a build below the
[rollback floor](../../docs/RELEASING.md#rollback-floor).

Read [the guide](../../docs/performance/ADAPTIVE-PLAYBACK-CONTAINER-ROOT.md)
before installing: requirements, sizing, security, install, verify and undo.

**Restart the plurxd container whenever the root has been recreated**, for
example after `systemctl restart plurx-native-root.service`. Until then every
new conversion fails with a 502. `check` shows it as `FAIL  same root`.

| File | What it is |
|---|---|
| [`setup`](setup) | `install`, `reset` and `undo` on the host. Adds one slice, one service and one needrestart rule. Refuses the uid of a person who logs in. |
| [`check`](check) | Read-only: each precondition as PASS or FAIL, with the fix. |
| [`docker-compose.native-root.example.yml`](docker-compose.native-root.example.yml) | The keys to merge into `docker-compose.override.yml`. |
| [`seccomp.json`](seccomp.json) | Docker's default profile with `clone3` allowed. |
| [`seccomp-upstream-v0.3.0.json`](seccomp-upstream-v0.3.0.json) | The unmodified original, `moby/profiles` `seccomp/v0.3.0`, commit `4b8214fc4971e06172938a1f1554ccff6647ee80`. |
| [`vm-proof`](vm-proof) | The automated proof, for a disposable VM only. Never run it on a machine in use. |

The two seccomp files are from the Moby project, Apache License 2.0; the text
is in [`MOBY-LICENSE`](../pi-runtime-assets/MOBY-LICENSE).
`tests/operations/test_container_native_root.py` holds the kit to the rules
the daemon enforces.
