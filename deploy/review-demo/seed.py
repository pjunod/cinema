#!/usr/bin/env python3
"""Fill a fresh Cinema server with openly licensed films and a reviewer account.

Safe to run again: finished downloads, passwords and accounts are kept.
"""
import hashlib
import json
import os
import secrets
import subprocess
import sys
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from xml.sax.saxutils import escape

BASE = os.environ.get("CINEMA_DEMO_URL", "http://127.0.0.1:32400")
STATE = Path(os.environ.get("CINEMA_DEMO_STATE", "/root/cinema-demo"))
MEDIA = Path(os.environ.get("CINEMA_DEMO_MEDIA", "/srv/cinema-demo/Open Films"))
WAIT_SECONDS = int(os.environ.get("CINEMA_DEMO_WAIT", "900"))
LIBRARY = "Open Films"
ARCHIVE = "https://archive.org/download/"

# title, year, source, SHA-256, plot, seconds in to take the poster from. All are Blender Foundation films under CC BY.
# Blender's own download site refuses AWS addresses, so these are the copies
# published on the Internet Archive.
FILMS = [
    ("Big Buck Bunny", "2008", "BigBuckBunny_124/Content/big_buck_bunny_720p_surround.mp4",
     "46f62396c755e1ed0ab856a1521378d54196e125ef1a1643a199af087a15046b",
     "A gentle giant rabbit takes his revenge on three woodland bullies.", 130),
    ("Elephants Dream", "2006", "ElephantsDream/ed_hd.mp4",
     "9766c83b135ef10df2d7f5b232058e93cef9199556b2cc44ca234b75e39b1e30",
     "Two characters explore a strange and seemingly infinite machine.", 60),
    ("Sintel", "2010", "Sintel/sintel-2048-stereo.mp4",
     "24820089e5882c604eec07d6a2382ab28d28a951909aea29b0ab63fb63d80299",
     "A lonely young woman searches the world for the dragon she befriended.", 130),
    ("Tears of Steel", "2012", "Tears-of-Steel/tears_of_steel_720p.mov",
     "efa9062d9cdb7a338e40ad530dfdf234806743f29ae6a1a136b97ece4e588e8f",
     "Warriors and scientists gather in Amsterdam to save the world from robots.", 280),
]
LICENCE = "(c) Blender Foundation. Licensed under Creative Commons Attribution."


def fetch_film(film):
    title, year, source, sha256, plot, poster_at = film
    target = MEDIA / f"{title}{Path(source).suffix}"
    if not target.exists():
        part = MEDIA.parent / f"{title}.download"
        # The archive can be slow, so an interrupted transfer resumes.
        subprocess.run(["curl", "-fsSL", "--retry", "10", "--retry-all-errors", "-C", "-",
                        "-o", str(part), ARCHIVE + source], check=True)
        with part.open("rb") as film_file:
            found = hashlib.file_digest(film_file, "sha256").hexdigest()
        if found != sha256:
            part.unlink()
            sys.exit(f"{title}: the download does not match its checksum")
        part.chmod(0o644)
        part.rename(target)
    nfo = target.with_suffix(".nfo")
    nfo.write_text(f"<movie><title>{escape(title)}</title><premiered>{year}-01-01</premiered>"
                   f"<plot>{escape(plot)} {LICENCE}</plot></movie>\n")
    nfo.chmod(0o644)
    # Without a poster of its own a film gets a wide frame, which looks wrong in
    # Cinema's tall cards and in 0.12.0 takes taps meant for the films beside it.
    poster = target.with_name(f"{title}-poster.jpg")
    if not poster.exists():
        part = MEDIA.parent / f"{title}.poster.jpg"
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-ss", str(poster_at), "-i", str(target),
                        "-frames:v", "1", "-vf", "crop=ih*2/3:ih,scale=600:900", str(part)], check=True)
        part.chmod(0o644)
        part.rename(poster)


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
