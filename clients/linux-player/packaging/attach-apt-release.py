#!/usr/bin/env python3
"""Attach verified Linux Player package files to an immutable Forgejo release."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from urllib.error import HTTPError
from urllib.parse import parse_qsl, urlencode, urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener
from uuid import uuid4


ATTACHMENT_ID = r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}"


class NoRedirects(HTTPRedirectHandler):
    def redirect_request(self, request, response, code, message, headers, new_url):
        return None


def release_files(directory):
    sums = directory / "SHA256SUMS"
    files = {}
    for line in sums.read_text(encoding="ascii").splitlines():
        digest, name = line.split(maxsplit=1)
        if not re.fullmatch(r"plurx-player_[a-zA-Z0-9.+~_:-]+", name) or name in files:
            raise ValueError(f"unexpected build output: {name}")
        path = directory / name
        if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
            raise ValueError(f"{name} differs from SHA256SUMS")
        files[name] = path
    packages = [name for name in files if name.endswith(".deb")]
    if len(packages) != 1:
        raise ValueError("expected exactly one Linux Player .deb")
    match = re.fullmatch(r"plurx-player_(\d[\w.+~:-]*)_amd64\.deb", packages[0])
    if match is None:
        raise ValueError(f"unexpected Linux Player package: {packages[0]}")
    version = match[1]
    buildinfo = directory / f"plurx-player_{version}_amd64.buildinfo"
    if not buildinfo.is_file():
        raise ValueError(f"{buildinfo.name} is missing")
    package = files[packages[0]]
    validate_buildinfo(buildinfo.read_bytes(), package)
    return version, files | {buildinfo.name: buildinfo, sums.name: sums}, package


def validate_buildinfo(data, package):
    content = data.decode("utf-8")
    checksum = hashlib.sha256(package.read_bytes()).hexdigest()
    section = re.search(r"(?m)^Checksums-Sha256:\n((?: .+\n)+)", content)
    subject = f" {checksum} {package.stat().st_size} {package.name}"
    if section is None or subject not in section[1].splitlines():
        raise ValueError(f".buildinfo does not attest {package.name}")


def companion_assets(records, origin):
    assets = {}
    for asset in records:
        name = asset["name"]
        attachment = asset["uuid"]
        if name in assets or not re.fullmatch(ATTACHMENT_ID, attachment):
            raise ValueError("duplicate companion attachment or invalid attachment UUID")
        # The release API identifies the attachment without trusting its download URL.
        assets[name] = f"{origin}/attachments/{attachment}"
    return assets


def oidc_attachment_reader(opener, origin):
    audience = os.environ.get("CINEMA_RELEASE_ATTACHMENT_AUDIENCE", "")
    if not re.fullmatch(r"u:[1-9][0-9]*:" + ATTACHMENT_ID, audience):
        raise ValueError("Configure the Cinema release attachment integration audience")

    server = urlsplit(origin)
    endpoint = urlsplit(os.environ["ACTIONS_ID_TOKEN_REQUEST_URL"])
    token_path = re.escape(server.path) + r"/api/actions/_apis/pipelines/workflows/[1-9][0-9]*/idtoken"
    query = parse_qsl(endpoint.query, keep_blank_values=True)
    if ((endpoint.scheme, endpoint.netloc) != (server.scheme, server.netloc)
            or not re.fullmatch(token_path, endpoint.path)
            or endpoint.fragment or any(key == "audience" for key, _ in query)):
        raise ValueError("Unexpected Forgejo Actions OIDC endpoint")

    token_url = endpoint._replace(query=urlencode(query + [("audience", audience)])).geturl()
    request_token = os.environ["ACTIONS_ID_TOKEN_REQUEST_TOKEN"]
    with opener.open(Request(token_url, headers={"Authorization": f"Bearer {request_token}"}),
                     timeout=30) as response:
        credentials = json.load(response)
    token = credentials.get("value") if isinstance(credentials, dict) else None
    if not isinstance(token, str) or not re.fullmatch(r"[\w-]+(?:\.[\w-]+){2}", token, re.ASCII):
        raise ValueError("Forgejo Actions did not issue a Cinema attachment credential")

    def read_attachment(url):
        attachment_id = url.removeprefix(f"{origin}/attachments/")
        if not re.fullmatch(ATTACHMENT_ID, attachment_id):
            raise ValueError("Cinema attachment URL escaped the protected byte route")
        return opener.open(Request(url, headers={"Authorization": f"Bearer {token}"}), timeout=60)

    return read_attachment


def download_companion(directory, staging_id, manifest_digest, origin, project, request, read_attachment):
    if not re.fullmatch(r"[1-9][0-9]*", staging_id):
        raise ValueError("expected the numeric private staging release ID")
    if not re.fullmatch(r"[a-f0-9]{64}", manifest_digest):
        raise ValueError("expected the exact staging SHA256SUMS digest")
    with request(project) as response:
        if json.load(response)["private"] is not True:
            raise ValueError("the companion capsule requires a private repository")
    with request(f"{project}/releases/{staging_id}") as response:
        staged = json.load(response)
    tag = staged["tag_name"]
    if not staged["draft"] or not re.fullmatch(r"cinema-runtime-staging-[a-f0-9-]+", tag):
        raise ValueError("the source must be a dedicated private staging draft")
    with request(f"{project}/releases/{staging_id}/assets") as response:
        assets = companion_assets(json.load(response), origin)

    directory.parent.mkdir(parents=True, exist_ok=True)
    directory.mkdir()
    sums = directory / "SHA256SUMS"
    with read_attachment(assets.pop(sums.name)) as response:
        content = response.read(16_385)
    if len(content) > 16_384 or hashlib.sha256(content).hexdigest() != manifest_digest:
        raise ValueError("the staging checksums differ from the dispatched receipt")
    sums.write_bytes(content)
    files = {}
    for line in content.decode("ascii").splitlines():
        digest, name = line.split(maxsplit=1)
        if not re.fullmatch(r"plurx-cinema-jellyfin-runtime_[a-zA-Z0-9.+_~-]+", name) or name in files:
            raise ValueError(f"unexpected companion build output: {name}")
        if not re.fullmatch(r"[a-f0-9]{64}", digest):
            raise ValueError(f"invalid companion digest: {name}")
        files[name] = digest

    packages = [name for name in files if name.endswith(".deb")]
    [name] = packages
    match = re.fullmatch(r"plurx-cinema-jellyfin-runtime_(\d[\w.+~-]*)_amd64\.deb", name)
    if match is None:
        raise ValueError("expected the single amd64 companion archive")
    version = match[1]
    base = name.removesuffix("_amd64.deb")
    expected = {name, *(base + suffix for suffix in (
        "_build.json", "_packaging.tar.gz", "_qualification.json", "_sources.tar.gz"
    ))}
    if set(files) != expected or set(assets) != expected:
        raise ValueError("incomplete companion release asset set")
    for name, checksum in files.items():
        path = directory / name
        with read_attachment(assets[name]) as response, path.open("xb") as output:
            shutil.copyfileobj(response, output)
        with path.open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != checksum:
                raise ValueError(f"{name} differs from the dispatched receipt")
    return version, base, {name: directory / name for name in files} | {sums.name: sums}


def validate_companion(directory, version, base, revision, approval):
    package = directory / f"{base}_amd64.deb"
    packaging = Path(__file__).resolve().parent
    lock = json.loads((packaging / "jellyfin-companion-lock.json").read_text())
    build = json.loads((directory / f"{base}_build.json").read_text())
    qualification_bytes = (directory / f"{base}_qualification.json").read_bytes()
    if hashlib.sha256(qualification_bytes).hexdigest() != approval["qualification_sha256"]:
        raise ValueError("companion qualification differs from protected approval")
    qualification = json.loads(qualification_bytes)
    if os.environ["FORGEJO_REF"] != "refs/heads/main":
        raise ValueError("companion releases require the protected main ref")
    if subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip() != revision:
        raise ValueError("companion checkout does not match this Forgejo run")
    qualified_head = approval["qualified_source"]
    if (not re.fullmatch(r"[a-f0-9]{40}", qualified_head)
            or qualification["companion_head"] != qualified_head
            or version != approval["version"]):
        raise ValueError("invalid qualified companion source commit")
    subprocess.run(["git", "merge-base", "--is-ancestor", qualified_head, revision], check=True)

    with tarfile.open(directory / f"{base}_packaging.tar.gz", "r:gz") as recipe:
        expected = {"build-jellyfin-companion.py", "jellyfin-cinema", "jellyfin-mpv", "jellyfin-companion-lock.json"}
        if "tools_sha256" in lock:
            expected.add("jellyfin-tool")
        if set(recipe.getnames()) != expected or len(recipe.getmembers()) != len(expected):
            raise ValueError("unexpected companion packaging archive members")
        for member in recipe.getmembers():
            source = (packaging / member.name).read_bytes()
            if not member.isfile() or member.size != len(source) or recipe.extractfile(member).read() != source:
                raise ValueError(f"{member.name} differs from the protected checkout")
    fields = subprocess.check_output(
        ["dpkg-deb", "--show", "--showformat=${Package} ${Version} ${Architecture}", str(package)],
        text=True,
    )
    if fields != f"plurx-cinema-jellyfin-runtime {version} amd64":
        raise ValueError("companion archive metadata does not match the release")
    with (directory / f"{base}_sources.tar.gz").open("rb") as stream:
        source_digest = hashlib.file_digest(stream, "sha256").hexdigest()
    with package.open("rb") as stream:
        package_digest = hashlib.file_digest(stream, "sha256").hexdigest()
    if (source_digest != lock["source_offer"]["source_archive_sha256"]
            or build["version"] != version
            or build["architecture"] != "amd64"
            or qualification["mpv_version"] != approval["mpv_version"]
            or build["tested_mpv_version"] != approval["mpv_version"]
            or qualification["frontend_candidate_sha256"] != approval["frontend_sha256"]
            or build["source_offer"] != lock["source_offer"]
            or build["elf_sha256"] != lock["elf_sha256"]
            or build.get("tools_sha256") != lock.get("tools_sha256")
            or approval["binary_sha256"] != package_digest
            or build["deb_sha256"] != package_digest
            or qualification["companion_candidate_sha256"] != package_digest):
        raise ValueError("companion build and bench receipts must attest the locked bytes")
    if lock.get("tools_sha256") and qualification.get("native_tools") != {
        "ffmpeg": "8.1.3-Jellyfin", "ffprobe": "8.1.3-Jellyfin", "transcode_probe_codec": "aac",
    }:
        raise ValueError("companion qualification is missing the native Cinema tool round trip")
    if ("usr/lib/plurx/cinema-jellyfin/sealed-ffprobe" in lock.get("tools_sha256", {})
            and qualification.get("standalone_probe") != {"codec": "aac", "headless_install": True}):
        raise ValueError("companion qualification is missing the headless install and standalone probe")
    if "dovi_split_patch_sha256" in lock:
        profile7 = qualification.get("profile7_fel", {})
        baseline = profile7.get("baseline", {})
        if (profile7.get("normal_launcher") is not True or profile7.get("private_jellyfin") is not True
                or profile7.get("mapper_active") is not True or profile7.get("composed") is not True
                or profile7.get("nlq_active") is not True
                or not isinstance(profile7.get("rendered_frames"), int) or profile7["rendered_frames"] < 100
                or not re.fullmatch(r"[a-f0-9]{64}", profile7.get("fixture_sha256", ""))
                or baseline.get("fixture_sha256") != profile7["fixture_sha256"]
                or baseline.get("composed") is not False or baseline.get("nlq_active") is not False):
            raise ValueError("the companion needs a normal-launch Profile 7 FEL reconstruction receipt")
    mat = qualification["mat"]
    dts = qualification["dts_fallback"]
    if (qualification["package_uninstall_and_original_mpv_byte_identity"] is not True
            or qualification["software_pq_vulkan"] is not True
            or qualification["private_elf_hashes_and_runtime_paths"] != len(lock["elf_sha256"])
            or not all(test["identical"] is True for test in mat.values())
            or set(mat) != {"synthetic", "atmos"}
            or dts["encoded_restored"] is not True
            or dts["mismatched_frames_without_realignment"] != 0
            or dts["pcm_channels"] != 8
            or dts["last_interval_exact_pcm_frames"] <= 0):
        raise ValueError("the companion needs a complete packaged playback receipt")


def attach(directory, staging_id=None):
    origin = os.environ["FORGEJO_SERVER_URL"].rstrip("/")
    repository = os.environ["FORGEJO_REPOSITORY"]
    revision = os.environ["FORGEJO_SHA"]
    project = f"{origin}/api/v1/repos/{repository}"
    api = f"{project}/releases"
    token = os.environ["RELEASE_TOKEN"]
    opener = build_opener(NoRedirects())

    def request(url, method="GET", payload=None, mime="application/json"):
        if not url.startswith(f"{origin}/"):
            raise ValueError("release URL escaped the Forgejo server")
        headers = {"Authorization": f"token {token}", "Content-Type": mime}
        return opener.open(Request(url, payload, headers, method=method), timeout=60)

    if staging_id is None:
        read_attachment = request
        version, files, package = release_files(directory)
        label = f"Linux Player {version}"
        receipt = f"CI-verified Linux Player Debian release. Source commit `{revision}`."
    else:
        approval_path = Path(__file__).with_name("jellyfin-companion-release.json")
        approval = json.loads(approval_path.read_text())
        read_attachment = oidc_attachment_reader(opener, origin)
        version, base, files = download_companion(
            directory, staging_id, approval["manifest_sha256"], origin, project,
            request, read_attachment,
        )
        validate_companion(directory, version, base, revision, approval)
        package = None
        label = f"Linux Cinema Jellyfin {version}"
        receipt = f"CI-verified APT package release. Source commit `{revision}`."

    # Encode Debian separators that Git tags cannot carry.
    tag = "plurx-player-deb-" + version.replace("_", "_u").replace(":", "_c").replace("~", "_t")

    def check_tag(required=False):
        try:
            with request(f"{project}/tags/{tag}") as response:
                tagged = json.load(response)["commit"]["sha"]
        except HTTPError as error:
            if error.code == 404 and not required:
                return
            raise
        if tagged != revision:
            raise ValueError(f"tag {tag} points to {tagged}, expected {revision}")

    check_tag()
    try:
        with request(f"{api}/tags/{tag}") as response:
            release = json.load(response)
    except HTTPError as error:
        if error.code != 404:
            raise
        body = {"tag_name": tag, "target_commitish": revision, "name": label,
                "body": receipt, "draft": True, "prerelease": True}
        with request(api, "POST", json.dumps(body).encode()) as response:
            release = json.load(response)

    if release["body"] != receipt or (release["draft"] and release["target_commitish"] != revision):
        raise ValueError(f"{tag} belongs to a different source commit")
    assets_url = f"{api}/{release['id']}/assets"
    with request(assets_url) as response:
        recorded = json.load(response)
    if staging_id is None:
        assets = {row["name"]: row["browser_download_url"] for row in recorded}
    else:
        assets = companion_assets(recorded, origin)
    if assets.keys() - files.keys() or (not release["draft"] and assets.keys() != files.keys()):
        raise ValueError(f"{tag} has an unexpected asset list")
    for name, path in files.items():
        data = path.read_bytes()
        if name in assets:
            with read_attachment(assets[name]) as response:
                existing = response.read()
                if package is not None and name.endswith(".buildinfo"):
                    # Build-Date is allowed to vary. Retain the original attestation.
                    validate_buildinfo(existing, package)
                elif existing != data:
                    raise ValueError(f"{tag}/{name} differs from the released bytes; bump the Debian version")
            continue
        boundary = uuid4().hex
        header = (f"--{boundary}\r\nContent-Disposition: form-data; "
                  f'name="attachment"; filename="{name}"\r\n'
                  "Content-Type: application/octet-stream\r\n\r\n")
        payload = header.encode("ascii") + data + f"\r\n--{boundary}--\r\n".encode("ascii")
        with request(f"{assets_url}?{urlencode({'name': name})}", "POST", payload,
                     f"multipart/form-data; boundary={boundary}"):
            pass
    def verify_companion_assets():
        with request(assets_url) as response:
            uploaded = companion_assets(json.load(response), origin)
        if set(uploaded) != set(files):
            raise ValueError(f"{tag} has an incomplete or ambiguous attachment set")
        for name, path in files.items():
            with path.open("rb") as local, read_attachment(uploaded[name]) as remote:
                if hashlib.file_digest(local, "sha256").digest() != hashlib.file_digest(remote, "sha256").digest():
                    raise ValueError(f"{tag}/{name} failed release readback")

    if release["draft"]:
        if staging_id is not None:
            verify_companion_assets()
        with request(f"{api}/{release['id']}", "PATCH", b'{"draft":false}') as response:
            if staging_id is not None and json.load(response)["draft"]:
                raise ValueError(f"{tag} was not published")
    check_tag(required=True)
    if staging_id is not None:
        verify_companion_assets()
    print(f"Forgejo release {tag} has the verified Linux Player package and its build inputs")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--staging-id")
    opts = parser.parse_args()
    try:
        if opts.staging_id:
            opts.directory.parent.mkdir(parents=True, exist_ok=True)
            with tempfile.TemporaryDirectory(prefix=opts.directory.name + "-", dir=opts.directory.parent) as work:
                attach(Path(work) / "capsule", opts.staging_id)
        else:
            attach(opts.directory)
    except HTTPError as error:
        sys.exit(f"attach-apt-release: Forgejo {urlsplit(error.url).path}: HTTP {error.code}")
    except (OSError, KeyError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"attach-apt-release: {error}")
