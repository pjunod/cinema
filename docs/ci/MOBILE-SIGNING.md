# Mobile signing runner recovery

See [Publishing](../PUBLISHING.md) for runner labels and release steps.

**When the publish job waits with no runner.** Read the signing runner's
`runner.err` before changing labels. Each line below names a cause:

| Log line | Cause and repair |
|---|---|
| `unauthenticated: unregistered runner` | Forgejo dropped the registration. Get a registration token from `GET /api/v1/repos/noirr/plurx/actions/runners/registration-token` (the web UI's runner-creation token is a different kind and is rejected). Run `forgejo-runner register` into a scratch directory with the four labels. Write the new `uuid` into the connection in `config.yaml` and the new token into the file its `token_url` names. Never add an inline `token` beside `token_url`: the runner refuses that config. |
| `connect: no route to host` to the forge | Check network connectivity first. macOS Local Network privacy can also block the runner in the owner’s login session. The approval is per binary and per user, and it appears in Settings only after macOS prompts. It cannot be added by hand. |

Do not restart the signing runner while a job runs. `launchctl kickstart -k`
ended an in-flight archive despite the runner's three-hour shutdown timeout.
Do not add `mobile-release` to a general Apple CI runner to unblock a queue:
the job then fails at export because that user has no Xcode account. The
private handoff records each controller's paths and registrations.

## Which platforms publish

A run starts every six hours, or when someone starts it by hand. It compares
`main` with the commit in each platform's last upload receipt
(`PLURX_MOBILE_STATE_DIR`) and publishes a platform only when that platform's
release inputs differ. A platform whose upload failed is tried again by the
next run. A platform with no receipt on `main`'s history is published if its
sources exist, so do not delete receipts to clean up: the next run would
upload an unchanged app.

The reader files and the caption test clip that the apps bundle from `crates/`
count as release inputs of the platforms that ship them.

If a run dies after a store accepts a build but before the receipt is written,
the next run uploads that platform once more under a newer number, or fails on
the duplicate if `main` has not moved. A failure that persists, such as expired
signing, is tried again every six hours until it is fixed.

A manual run takes three optional inputs. `platforms` limits it to the named
platforms. `rebuild` set to `true` builds those although nothing in them
changed. `base_sha` compares with that commit instead of the last upload. Use
`rebuild` to replace a build that a store accepted and then
rejected in processing. `main` must have moved past that build first: the
publisher skips a build number it has already submitted.

CI Fleet's Releases page starts the same manual run. When someone pauses
automatic builds there, `pauses.json` beside the receipts says so and scheduled
runs build nothing; manual runs still build.
