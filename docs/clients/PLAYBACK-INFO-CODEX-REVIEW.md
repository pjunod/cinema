# Cinema playback info · Codex assessment

**Open for comparison · 12 December 2026**
Owner Codex · Effort `E-D2DB493A02` · Branch `codex/cinema-playback-info-review`
Reviewed source `6e4bdc1afd25798e168bd8f976d19a9e97804611`

This is the first independent proposal. Preserve it for reciprocal review with Fable before choosing a release design. The [September redesign](PLAYBACK-INFO-REDESIGN.md) and [current input contract](PLAYER-INPUT-CONTRACT.md) remain the baseline.

## Review the proposal

Open [audit.html](../mockups/playback-info-codex/audit.html) locally for the full findings, source locations, searchable 87-field map, release checks and renderings. Open [index.html](../mockups/playback-info-codex/index.html) locally to switch devices and scenarios. Both work offline. Keep the images beside the HTML.

Start with the playback method and its cause. Open individual topics from Overview. Keep Compact available during playback and put technical history in Diagnostics. Preserve source, encoded stream and player dimensions as distinct observations. Keep real zeros visible. Suppress unsupported optional readings and their empty sections.

The review found a constant Source read fallback, native Details filtering that hides eligible HDR facts, inconsistent audio provenance and server placeholders. The file overview paths reviewed already guard live tuner and edge rows. Reproduce any suspected leakage across session changes before attributing it to those rows.

| Target | Movie | Live TV |
|---|---|---|
| Web | [Transcode](../mockups/playback-info-codex/0.png) | [Remux](../mockups/playback-info-codex/0-live.png) |
| Android | [Transcode](../mockups/playback-info-codex/1.png) | [Remux](../mockups/playback-info-codex/1-live.png) |
| iOS | [Transcode](../mockups/playback-info-codex/2.png) | [Remux](../mockups/playback-info-codex/2-live.png) |
| iPadOS | [Transcode](../mockups/playback-info-codex/3.png) | [Remux](../mockups/playback-info-codex/3-live.png) |
| Apple TV | [Transcode](../mockups/playback-info-codex/4.png) | [Remux](../mockups/playback-info-codex/4-live.png) |
| Google TV | [Transcode](../mockups/playback-info-codex/5.png) | [Remux](../mockups/playback-info-codex/5-live.png) |

## Evidence and comparison

The browser study used synthetic playback facts. Chrome exercised seven scenarios at each of six sizes, including topic navigation, Compact, dismissal and reopening. Physical remotes, accessibility, actual telemetry and gesture handling still need device testing.

After both independent assessments are available, compare their source evidence, first-screen priorities, topic navigation, focus restoration, missing-data rules and proposed qualification steps. Record agreements and disagreements separately from this snapshot. Leave the final direction open for the user.
