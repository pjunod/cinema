"""Exercise exact-image publication with a disposable, deterministic registry."""
import os
import shutil
from pathlib import Path
import subprocess
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().parents[2] / "scripts/registry-push"
IMAGE_ID = "sha256:" + "a" * 64
DIGEST = "sha256:" + "b" * 64
OTHER = "sha256:" + "c" * 64
DOCKER = """#!/usr/bin/env bash
set -eu
echo "$*" >> "$TRANSCRIPT"
if [[ "$1" == build ]]; then echo "builder ${BUILDX_BUILDER-}" >> "$TRANSCRIPT"; fi
case "$1 $2" in
  'buildx imagetools')
    if [[ "$SCENARIO" == missing || ( "$SCENARIO" == build && ! -f "$BUILT" ) ]]; then echo 'manifest unknown' >&2; exit 1; fi
    if [[ "$SCENARIO" == moved && -f "$PULLED" ]]; then echo "Digest: $OTHER"; else echo "Digest: $DIGEST"; fi ;;
  'pull --platform') touch "$PULLED" ;;
  'pull --quiet')
    if [[ -z "${PUBLISHED-}" ]]; then echo 'manifest unknown' >&2; exit 1; fi
    if [[ "$PUBLISHED" == unreachable ]]; then echo 'connection refused' >&2; exit 1; fi ;;
  'image inspect')
    case "$4" in
      '{{.Id}}') if [[ "$SCENARIO" == conflict ]]; then echo "$OTHER"; else echo "$EXPECTED"; fi ;;
      *Architecture*) echo linux/amd64 ;;
      *revision*) if [[ "$5" == *:main ]]; then echo "$PUBLISHED"; else echo "$PLURX_BUILD_SHA"; fi ;;
      *source*) echo "$PLURX_SOURCE_URL" ;;
      *) exit 2 ;;
    esac ;;
  'run --rm') if [[ "${!#}" == --version ]]; then echo "plurxd ($PLURX_BUILD_REF)"; else echo "$PLURX_BUILD_SHA"; fi ;;
  'build '*) touch "$BUILT" ;;
  'tag '*|'push '*) ;;
  *) exit 2 ;;
esac
"""


class RegistryPushCase(unittest.TestCase):
    def test_docker_up_resolves_ssh_and_scp_origins_to_the_registry_port(self):
        # Preserve the landed regression ID: explicit public defaults supersede
        # the former attempt to infer a registry from SSH/scp Git transports.
        source = SCRIPT.parents[1]
        public = "ghcr.io/pjunod/cinema-media-runtime"
        origins = [None, "https://github.com/pjunod/cinema.git",
                   "ssh://git@forge.example:222/noirr/plurx.git",
                   "git@forge.example:noirr/plurx.git"]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "scripts").mkdir()
            (root / "deploy").mkdir()
            shutil.copy2(source / "Makefile", root / "Makefile")
            (root / "Cargo.toml").write_text('[workspace.package]\nversion = "0.0.0"\n')
            (root / "scripts/validate-docker-startup-budget").write_text('print("1500s")\n')
            (root / "scripts/docker-hardware").write_text('print("docker-compose.yml")\n')
            # Unconfigured image sharing: no verdict, so docker-up builds.
            (root / "scripts/shared-image").write_text("pass\n")
            (root / "scripts/plurxd-variant").write_text('print("standalone")\n')
            docker = root / "docker"
            docker.write_text('#!/bin/sh\nprintf "%s\\n" "$PLURX_MEDIA_RUNTIME_REPOSITORY_DEFAULT" "$*"\n')
            docker.chmod(0o755)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            env = dict(os.environ, PATH=f"{root}:{os.environ['PATH']}")
            for key in ("PLURX_MEDIA_RUNTIME_REPOSITORY", "PLURX_MEDIA_RUNTIME_REPOSITORY_DEFAULT",
                        "PLURX_MEDIA_REGISTRY", "MAKEFLAGS", "MFLAGS"):
                env.pop(key, None)
            for origin in origins:
                with self.subTest(origin=origin):
                    if origin:
                        subprocess.run(["git", "config", "remote.origin.url", origin], cwd=root, check=True)
                    result = subprocess.run(["make", "--no-print-directory", "docker-up"],
                                            cwd=root, env=env, capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertIn(public + "\ncompose up -d --build", result.stdout)
                    build = subprocess.run(["make", "--no-print-directory", "-n", "docker"],
                                           cwd=root, env=env, capture_output=True, text=True)
                    self.assertEqual(build.returncode, 0, build.stderr)
                    self.assertIn('--build-arg PLURX_MEDIA_RUNTIME_REPOSITORY="' + public + '"', build.stdout)
            mirror = "mirror.invalid:5000/custom/media-runtime"
            result = subprocess.run(["make", "--no-print-directory", "docker-up",
                                     "PLURX_MEDIA_RUNTIME_REPOSITORY=" + mirror],
                                    cwd=root, env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn(mirror + "\ncompose up -d --build", result.stdout)
            compose = (source / "deploy/docker-compose.yml").read_text()
            self.assertIn("PLURX_MEDIA_RUNTIME_REPOSITORY: ${PLURX_MEDIA_RUNTIME_REPOSITORY:-"
                          "${PLURX_MEDIA_RUNTIME_REPOSITORY_DEFAULT:-" + public + "}}", compose)
            self.assertNotIn("PLURX_MEDIA_REGISTRY", compose)


    def test_source_publication_build_forwards_registry_without_changing_the_media_pin(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                            "-c", "core.hooksPath=/dev/null", "commit", "--allow-empty",
                            "-qm", "fixture"], cwd=root, check=True)
            sha = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
            (root / "scripts").mkdir()
            docker = root / "docker"
            docker.write_text(DOCKER)
            docker.chmod(0o755)
            smoke = root / "scripts/container-smoke"
            smoke.write_text('#!/bin/sh\necho "smoke $1" >> "$TRANSCRIPT"\n')
            smoke.chmod(0o755)
            env_shared = f"build-{sha}-amd64-cluster"
            for override, repository in ((None, None),
                                         ("mirror.invalid:5000/custom/media-runtime", None),
                                         (None, "registry.example:5000/you/plurxd")):
                with self.subTest(media_registry=override, repository=repository):
                    suffix = "repository" if repository else ("default" if override is None else "mirror")
                    transcript = root / (suffix + ".log")
                    env = dict(os.environ, PATH=f"{root}:{os.environ['PATH']}",
                               PLURX_REGISTRY="registry.invalid:3000", PLURX_BUILD_SHA=sha,
                               BUILDX_BUILDER="plurx-main-fixture",
                               PLURX_BUILD_REF=sha, PLURX_SOURCE_URL="https://forge.invalid/repo",
                               DIGEST=DIGEST, EXPECTED=IMAGE_ID, OTHER=OTHER, SCENARIO="build",
                               BUILT=str(root / (suffix + ".built")),
                               PULLED=str(root / (suffix + ".pulled")), TRANSCRIPT=str(transcript))
                    env.pop("PLURX_EXPECTED_IMAGE_ID", None)
                    env.pop("PLURX_MEDIA_RUNTIME_REPOSITORY", None)
                    env.pop("PLURX_IMAGE_REPOSITORY", None)
                    if repository is not None:
                        # Any operator's own repository replaces this project's path.
                        env["PLURX_IMAGE_REPOSITORY"] = repository
                    if override is not None:
                        env["PLURX_MEDIA_RUNTIME_REPOSITORY"] = override
                    result = subprocess.run([str(SCRIPT)], cwd=root, env=env,
                                            text=True, capture_output=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    calls = transcript.read_text().splitlines()
                    builds = [call for call in calls if call.startswith("build ")]
                    self.assertEqual(len(builds), 1, calls)
                    self.assertEqual(calls.count("builder plurx-main-fixture"), 1, calls)
                    self.assertIn("--build-arg PLURX_MEDIA_RUNTIME_REPOSITORY=" + (override or "ghcr.io/pjunod/cinema-media-runtime"), builds[0])
                    self.assertIn("--build-arg PLURX_BUILD_SHA=" + sha, builds[0])
                    self.assertNotIn("PLURX_MEDIA_RUNTIME_DIGEST=", builds[0])
                    self.assertFalse(any("docker/Dockerfile.media-runtime" in call for call in calls))
                    self.assertFalse(any("linux-dolby-package" in call for call in calls))
                    image = repository or "registry.invalid:3000/noirr/plurxd"
                    smoke_index = calls.index("smoke " + image + ":sha-" + sha[:12])
                    self.assertGreater(calls.index("tag " + image + ":sha-" + sha[:12] + " " + image + ":main"), smoke_index)
                    # docker-up finds the image by commit, before :main names it.
                    shared = calls.index("push " + image + ":" + env_shared)
                    self.assertGreater(shared, smoke_index)
                    self.assertLess(shared, calls.index("push " + image + ":main"))
                    self.assertIn(" --load ", builds[0])

    def test_main_only_moves_forward(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            git = ["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                   "-c", "core.hooksPath=/dev/null"]
            subprocess.run(["git", "init", "-q", "-b", "main"], cwd=root, check=True)

            def commit(message):
                subprocess.run([*git, "commit", "--allow-empty", "-qm", message], cwd=root, check=True)
                return subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()

            old, sha, new = commit("old"), commit("this"), commit("new")
            subprocess.run(["git", "checkout", "-q", "-b", "side", old], cwd=root, check=True)
            side = commit("side")
            subprocess.run(["git", "checkout", "-q", "--detach", sha], cwd=root, check=True)
            (root / "scripts").mkdir()
            for path, body in ((root / "docker", DOCKER),
                               (root / "scripts/container-smoke", "#!/bin/sh\n")):
                path.write_text(body)
                path.chmod(0o755)
            # published: (exit code, builds, pushes the commit's tags, moves :main)
            for published, expected in ((old, (0, True, True, True)),
                                        (sha, (0, False, False, False)),
                                        (new, (0, True, True, False)),
                                        (side, (1, True, True, False)),
                                        ("f" * 40, (1, True, True, False)),
                                        ("unreachable", (1, False, False, False))):
                with self.subTest(published=published):
                    transcript = root / f"{published}.log"
                    env = dict(os.environ, PATH=f"{root}:{os.environ['PATH']}",
                               PLURX_REGISTRY="registry.invalid", PLURX_BUILD_SHA=sha,
                               PLURX_BUILD_REF=sha, PLURX_SOURCE_URL="https://forge.invalid/repo",
                               DIGEST=DIGEST, EXPECTED=IMAGE_ID, OTHER=OTHER, SCENARIO="build",
                               PUBLISHED=published, BUILT=str(root / f"{published}.built"),
                               PULLED=str(root / f"{published}.pulled"), TRANSCRIPT=str(transcript))
                    env.pop("PLURX_EXPECTED_IMAGE_ID", None)
                    env.pop("PLURX_IMAGE_REPOSITORY", None)
                    result = subprocess.run([str(SCRIPT)], cwd=root, env=env, text=True, capture_output=True)
                    calls = transcript.read_text().splitlines()
                    self.assertEqual((result.returncode,
                                      any(call.startswith("build ") for call in calls),
                                      any(call.startswith("push ") and ":build-" in call for call in calls),
                                      any(call.startswith("push ") and call.endswith(":main") for call in calls)),
                                     expected, result.stderr)

    def test_verified_publication_requires_the_reviewed_manifest_and_configuration(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                            "-c", "core.hooksPath=/dev/null", "commit", "--allow-empty",
                            "-qm", "fixture"], cwd=root, check=True)
            sha = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
            (root / "scripts").mkdir()
            docker = root / "docker"
            docker.write_text(DOCKER)
            docker.chmod(0o755)
            smoke = root / "scripts/container-smoke"
            smoke.write_text('#!/bin/sh\necho "smoke $1" >> "$TRANSCRIPT"\n')
            smoke.chmod(0o755)
            ref = "registry.invalid/noirr/plurxd"
            immutable = f"{ref}:sha-{sha[:12]}"
            for scenario in ("missing", "conflict", "moved", "empty", "malformed", "match"):
                with self.subTest(scenario=scenario):
                    transcript = root / f"{scenario}.log"
                    transcript.touch()
                    env = dict(os.environ, PATH=f"{root}:{os.environ['PATH']}",
                               PLURX_REGISTRY="registry.invalid", PLURX_BUILD_SHA=sha,
                               PLURX_BUILD_REF=sha, PLURX_SOURCE_URL="https://forge.invalid/repo",
                               PLURX_EXPECTED_IMAGE_ID={"empty": "", "malformed": "sha256:x"}.get(scenario, IMAGE_ID),
                               DIGEST=DIGEST, EXPECTED=IMAGE_ID, OTHER=OTHER, SCENARIO=scenario,
                               PULLED=str(root / f"{scenario}.pulled"), TRANSCRIPT=str(transcript))
                    result = subprocess.run([str(SCRIPT)], cwd=root, env=env,
                                            text=True, capture_output=True)
                    calls = transcript.read_text().splitlines()
                    self.assertFalse(any(call.startswith("build ") for call in calls))
                    if scenario != "match":
                        self.assertNotEqual(result.returncode, 0)
                        self.assertFalse(any(call.startswith(("tag ", "push ")) for call in calls))
                        continue
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertIn(f"pull --platform linux/amd64 {ref}@{DIGEST}", calls)
                    self.assertIn(f"image inspect --format {{{{.Id}}}} {ref}@{DIGEST}", calls)
                    self.assertIn(f"smoke {IMAGE_ID}", calls)
                    self.assertIn(f"tag {IMAGE_ID} {ref}:main", calls)
                    self.assertEqual(calls[-2:], [f"push {ref}:main", f"buildx imagetools inspect {ref}:main"])
                    self.assertEqual(calls.count(f"buildx imagetools inspect {immutable}"), 2)
                    self.assertTrue(all(IMAGE_ID in call for call in calls if call.startswith("run ")))
