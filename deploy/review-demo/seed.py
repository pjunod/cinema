#!/usr/bin/env python3
"""Fill a fresh Cinema server with openly licensed films and a reviewer account.

Safe to run again: finished downloads, passwords and accounts are kept.
"""
import json
import os
import secrets
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.request
import zipfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from xml.sax.saxutils import escape

BASE = os.environ.get("CINEMA_DEMO_URL", "http://127.0.0.1:32400")
STATE = Path(os.environ.get("CINEMA_DEMO_STATE", "/root/cinema-demo"))
MEDIA = Path(os.environ.get("CINEMA_DEMO_MEDIA", "/srv/cinema-demo/Open Films"))
WAIT_SECONDS = int(os.environ.get("CINEMA_DEMO_WAIT", "900"))
LIBRARY = "Open Films"
BLENDER = "https://download.blender.org/"

# title, year, source, plot. All are Blender Foundation films under CC BY.
FILMS = [
    ("Big Buck Bunny", "2008", "demo/movies/BBB/bbb_sunflower_1080p_30fps_normal.mp4.zip",
     "A gentle giant rabbit takes his revenge on three woodland bullies."),
    ("Elephants Dream", "2006", "ED/elephantsdream-1024-h264-st-aac.mov",
     "Two characters explore a strange and seemingly infinite machine."),
    ("Sintel", "2010", "durian/movies/Sintel.2010.720p.mkv.zip",
     "A lonely young woman searches the world for the dragon she befriended."),
    ("Tears of Steel", "2012", "demo/movies/ToS/tears_of_steel_720p.mov",
     "Warriors and scientists gather in Amsterdam to save the world from robots."),
]
LICENCE = "(c) Blender Foundation. Licensed under Creative Commons Attribution."


def fetch_film(film):
    title, year, source, plot = film
    suffix = Path(source.removesuffix(".zip")).suffix
    target = MEDIA / f"{title}{suffix}"
    if not target.exists():
        part = MEDIA.parent / f"{title}.download"
        with urllib.request.urlopen(BLENDER + source, timeout=60) as reply, part.open("wb") as out:
            shutil.copyfileobj(reply, out, 1 << 20)
        ready = part
        if source.endswith(".zip"):
            ready = MEDIA.parent / f"{title}.film"
            with zipfile.ZipFile(part) as archive:
                # Read by our own name; never extract to a path the archive picks.
                member = max(archive.infolist(), key=lambda entry: entry.file_size)
                with archive.open(member) as source_file, ready.open("wb") as out:
                    shutil.copyfileobj(source_file, out, 1 << 20)
            part.unlink()
        subprocess.run(["ffprobe", "-v", "error", "-show_format", str(ready)],
                       check=True, stdout=subprocess.DEVNULL)
        ready.chmod(0o644)
        ready.rename(target)
    nfo = target.with_suffix(".nfo")
    nfo.write_text(f"<movie><title>{escape(title)}</title><premiered>{year}-01-01</premiered>"
                   f"<plot>{escape(plot)} {LICENCE}</plot></movie>\n")
    nfo.chmod(0o644)


def call(method, path, body=None, token=None):
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(BASE + path, data=data, method=method, headers=headers)
    with urllib.request.urlopen(request, timeout=30) as reply:
        raw = reply.read()
    return json.loads(raw) if raw else None


def wait_for(what, check):
    deadline = time.monotonic() + WAIT_SECONDS
    while True:
        try:
            if check():
                return
        except (OSError, ValueError):
            pass
        if time.monotonic() >= deadline:
            sys.exit(f"timed out waiting for {what}")
        time.sleep(2)


def ready():
    with urllib.request.urlopen(BASE + "/readyz", timeout=5) as reply:
        return reply.status == 200


def password(name):
    path = STATE / f"{name}-password"
    if not path.exists():
        descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(descriptor, "w") as out:
            out.write(secrets.token_hex(8) + "\n")
    return path.read_text().strip()


def login(name):
    return call("POST", "/api/v1/auth/login",
                {"username": name, "password": password(name), "device": "demo-seed"})["token"]


def main():
    STATE.mkdir(parents=True, exist_ok=True)
    MEDIA.mkdir(parents=True, exist_ok=True)
    for directory in (MEDIA.parent, MEDIA):
        directory.chmod(0o755)

    # Claim the admin account before the slow downloads.
    wait_for("the server", ready)
    try:
        admin = call("POST", "/api/v1/setup",
                     {"username": "demo-admin", "password": password("demo-admin")})["token"]
    except urllib.error.HTTPError as error:
        if error.code != 409:
            raise
        admin = login("demo-admin")

    with ThreadPoolExecutor(len(FILMS)) as pool:
        list(pool.map(fetch_film, FILMS))

    if "review" not in {user["username"] for user in call("GET", "/api/v1/users", token=admin)}:
        call("POST", "/api/v1/users",
             {"username": "review", "password": password("review"), "is_admin": False}, admin)
    libraries = {entry["name"]: entry for entry in call("GET", "/api/v1/libraries", token=admin)}
    library = libraries.get(LIBRARY) or call(
        "POST", "/api/v1/libraries",
        {"name": LIBRARY, "kind": "home", "paths": [str(MEDIA)]}, admin)

    # Check what the reviewer will see, using the reviewer's own account.
    reviewer = login("review")
    if call("GET", "/api/v1/me", token=reviewer).get("is_admin") is not False:
        sys.exit("the reviewer account must not be an administrator")

    def films_visible():
        page = call("GET", f"/api/v1/libraries/{library['id']}/items", token=reviewer)
        items = page if isinstance(page, list) else page["items"]
        return {film[0] for film in FILMS} <= {item["title"] for item in items}

    wait_for("the films to appear", films_visible)
    print(f"seeded {len(FILMS)} films for the review account")


if __name__ == "__main__":
    main()
