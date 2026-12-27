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

A push run compares `main` with the commit in each platform's last upload
receipt (`PLURX_MOBILE_STATE_DIR`). It publishes a platform only when that
platform's release inputs differ. Several runs queued behind one change
therefore upload it once, and a platform whose upload failed goes out with the
next mobile release. A platform with no receipt on `main`'s history uses the
push range instead. Do not delete receipts to clean up: the next run would then
fall back to the push range.

A manual run uses the `base_sha` it is given, whether or not the platform was
uploaded since. Use one to replace a build that a store accepted and then
rejected in processing. `main` must have moved past that build first: the
publisher skips a build number it has already submitted.
