# Home library placement and the Shortcuts row

**Status:** open (building) · **Started:** 2026-12-30

Every library, local or shared, has one of three places, chosen per person in
Customize Home and stored on the server with the rest of the Home layout:

| Place | What Home shows |
|---|---|
| **Row** | The library is its own poster row, ordered among the other rows. |
| **Shortcut** | A tile for the library in the one Shortcuts row. |
| **Off** | Nothing. The library is reached from Libraries. |

The Shortcuts row also holds other destinations (Live TV, Recordings, Library
channels) and custom rows. It is an ordinary Home row: it can be moved or
hidden. Customize Home exists on web, Apple (iOS, iPadOS, tvOS) and Android
(phone, tablet, TV), and all of them edit the same stored layout.

This replaces the single `libraries` entry ("Library previews"), which showed
every library or none, and it is why Home no longer differs between web and
the apps: Home is whatever the layout says, on every client.

## 1. Keys

A layout entry key, or a shortcut target, is one of:

| Key | Meaning | Entry | Shortcut |
|---|---|---|---|
| `continue_watching`, `next_up`, `binging`, `watchlist`, `favorites`, `recently_added`, `coming_soon` | Built-in rows, unchanged | yes | no |
| `shortcuts` | The Shortcuts row | yes | no |
| `row:<id>` | A custom row | yes | yes |
| `library:<id>` | A library on this server | yes | yes |
| `shared:<import>:<library>` | A library shared with this viewer. `<import>` is the import's UUID and `<library>` the Source's decimal library id, both exactly the strings `import_id` and `library_id` of `GET /api/v1/shared/libraries`. A client treats both as opaque strings | yes | yes |
| `dest:live_tv`, `dest:recordings`, `dest:channels` | A destination of the app | no | yes |
| `libraries` | **Legacy.** Accepted on save, expanded on read (§3), never returned by `/home/layout` | accepted | no |

A library's place follows from the layout; it is not stored twice:

- **Shortcut** when its key is in `shortcuts`.
- **Row** when it is not a shortcut and its entry is not hidden.
- **Off** otherwise.

## 2. API

### `GET /api/v1/home/layout`

```json
{
  "entries": [{"key": "shortcuts", "hidden": false},
              {"key": "continue_watching", "hidden": false},
              {"key": "library:1", "hidden": false},
              {"key": "library:4", "hidden": true},
              {"key": "shared:6f1c2a9e-3b7d-4c55-9a10-2d8e4f6b7c01:9", "hidden": true}],
  "shortcuts": ["library:4", "shared:6f1c2a9e-3b7d-4c55-9a10-2d8e4f6b7c01:9", "dest:live_tv"],
  "libraries": [
    {"key": "library:1", "scope": "local", "library_id": 1, "name": "Movies", "kind": "movies", "place": "row"},
    {"key": "library:4", "scope": "local", "library_id": 4, "name": "Home videos", "kind": "homevideos", "place": "shortcut"},
    {"key": "shared:6f1c2a9e-3b7d-4c55-9a10-2d8e4f6b7c01:9", "scope": "shared", "import_id": "6f1c2a9e-3b7d-4c55-9a10-2d8e4f6b7c01", "library_id": "9", "source_name": "Lakehouse", "place": "shortcut"}
  ],
  "destinations": ["dest:live_tv", "dest:recordings", "dest:channels"],
  "source": "user",
  "rows": [],
  "can_manage_household": false,
  "is_admin": false
}
```

- `entries` holds an entry for **every** library the viewer has, local and
  shared, so an editor never has to invent one. A library that is Off or a
  Shortcut is a hidden entry.
- `libraries` is the catalogue an editor lists, local first in the server's
  library order, then shared in `/shared/libraries` order. A shared library
  carries no `name` or `kind`: this server does not hold them. A client reads
  them from `GET /api/v1/shared/imports/{import}/libraries` as it already does
  for shared browsing, and shows `source_name` alone until that answers.
- `destinations` is every destination key the server accepts. A client offers
  and draws only those it has a screen for and that are enabled for the viewer.
- `source`, `rows`, `can_manage_household`, `is_admin` are unchanged.

### `PUT /api/v1/home/layout`, `PUT /api/v1/home/default-layout`

Body `{"entries": [...], "shortcuts": [...]}`.

- `shortcuts` omitted keeps the stored shortcuts (a client that predates them
  cannot erase them). `[]` clears them.
- Refused with 400: an unknown key, a key twice in `entries` or twice in
  `shortcuts`, a `dest:` key in `entries`, a built-in in `shortcuts`, more than
  200 entries or 50 shortcuts, a library that is both a shortcut and a visible
  entry, a `row:` the caller cannot see, a library or share the caller does
  not have.
- To set a place an editor sends: **Row** → the entry with `hidden: false`,
  not in `shortcuts`; **Shortcut** → the key in `shortcuts` and its entry
  `hidden: true`; **Off** → the entry `hidden: true`, not in `shortcuts`.
- The household default may place local libraries and destinations. Shared
  libraries are per viewer; in a household default they apply to whoever has
  them and are dropped for everyone else.

`DELETE` on either route is unchanged.

### `GET /api/v1/home/rows`

What Home draws. `layout` lists visible, non-empty entries in order:

```json
{
  "layout": [
    {"key": "shortcuts", "kind": "shortcuts"},
    {"key": "continue_watching", "kind": "builtin"},
    {"key": "library:1", "kind": "library", "library_id": 1},
    {"key": "row:12", "kind": "row", "row_id": 12},
    {"key": "shared:6f1c2a9e-3b7d-4c55-9a10-2d8e4f6b7c01:9", "kind": "shared_library", "import_id": "6f1c2a9e-3b7d-4c55-9a10-2d8e4f6b7c01", "library_id": "9", "source_name": "Lakehouse"},
    {"key": "libraries", "kind": "builtin"}
  ],
  "shortcuts": [
    {"key": "library:4", "kind": "library", "library_id": 4, "title": "Home videos", "library_kind": "homevideos"},
    {"key": "shared:6f1c2a9e-3b7d-4c55-9a10-2d8e4f6b7c01:9", "kind": "shared_library", "import_id": "6f1c2a9e-3b7d-4c55-9a10-2d8e4f6b7c01", "library_id": "9", "source_name": "Lakehouse"},
    {"key": "dest:live_tv", "kind": "destination"},
    {"key": "row:12", "kind": "row", "row_id": 12, "title": "Date night"}
  ],
  "rows": {"12": {"title": "Date night", "items": [], "total": 0}}
}
```

- `kind: "shortcuts"` appears only when `shortcuts` is not empty. Its tiles are
  the top-level `shortcuts` array, in order.
- `kind: "library"`: the client draws that library's poster row from the
  `GET /api/v1/home/previews` it already loads (`libraries[].library.id`), titled
  with the library's name, with "view all" opening the library. A library with
  no titles is left out by the client.
- `kind: "shared_library"`: the client draws the row from the first page of
  `GET /api/v1/shared/imports/{import}/libraries/{library}/items`, titled with
  the library's name and marked "From {source_name}". While the Source is away
  (503) the row is left out; nothing stale is drawn.
- A shared library is listed and drawn only while the switch for its kind of
  source (Cinema sharing, or Plex sources) is on. Its place is kept: a layout
  saved while the switch is off still holds it, and it returns with the switch.
- Neither route reads the Source or asks Plex about the viewer's account, so
  both may name a Plex library the viewer's own account does not show. Its row
  draws nothing and its tile carries only the server's name.
- A Plex server whose row in `/shared/libraries` says `account_link_required`
  is not read. Its rows are left out; a tile stays, and opens the page that asks
  the viewer to link an account.
- A shortcut tile opens: a library → that library's browse screen; a shared
  library → its shared browse screen; `dest:live_tv` / `dest:recordings` /
  `dest:channels` → that screen; a row → the row's "see all" listing. A tile
  whose destination the client lacks or the viewer cannot use is not drawn.
- `rows` also holds the first page of a custom row that is only a Shortcuts
  tile, so its tile can be drawn (§2.1). A row is drawn as a row only where
  `layout` names it.
- `{"key": "libraries", "kind": "builtin"}` is a **compatibility entry** for
  app builds that predate this document: it is emitted once, where the first
  visible local library row stands, when at least one local library is a Row.
  Those builds draw every library there, as they always did. **A client that
  implements this document ignores the key `libraries`.**

### 2.1 Shortcut tiles

A tile is a picture of what it opens, not a button. On every client:

- **Size.** A 16:9 card as wide as that client's landscape cards (the
  Continue watching card), in a row that scrolls sideways like any other.
- **Artwork.** The newest titles of what the tile opens, newest first, taken
  from what Home already loads:

  | Tile | Titles |
  |---|---|
  | A library on this server | that library's page in `GET /api/v1/home/previews` |
  | A shared library | the first page of `GET /api/v1/shared/imports/{import}/libraries/{library}/items`, as for its row |
  | A custom row | `rows[<id>].items` |
  | A destination | none |

  Titles without artwork are skipped. When the first with artwork is a movie,
  show, book or audiobook, the tile shows up to three posters side by side in
  equal columns, each cropped to fill. Otherwise (a video, photo or folder)
  it shows that one picture, cropped to fill. A poster column uses the
  title's poster and the single picture its wide artwork, each falling back
  to the other. Artwork is decoration: it has no
  accessible name and is never a separate target.
- **Label.** Over a dark gradient along the bottom edge: the tile's title,
  and under it one muted line, "On this server", "From {source}" or, for a
  custom row, its count ("12 titles"). A destination has no second line.
- **No artwork.** A destination, an empty library or row, or a shared library
  whose Source has not answered: the same card on the raised surface colour
  with the destination's or library kind's icon large in the upper left, and
  the same label. It is never smaller than a tile with artwork.
- **Focus.** On television the tile takes the client's card focus treatment,
  and Up, Down, Left and Right move as they do on a poster row.

## 3. What an existing layout becomes

Nobody's Home changes on upgrade until they change it, with one exception
stated at the end.

- A stored `libraries` entry is expanded, where it stands, into one entry per
  local library, each hidden exactly when `libraries` was. A layout nobody
  stored has `libraries` last and visible, so it becomes every local library
  as a Row at the end: Home as web and Android drew it.
- A local library the layout never mentioned (added later) is appended as a
  visible Row, as a built-in or a household row added later already is.
- A shared library the layout never mentioned is appended hidden: Off. Shared
  libraries were on nobody's Home before.
- `shortcuts` missing from a stored layout is placed first. It draws nothing
  while it is empty.
- Web's "Group by Category / Share name" on Home is gone: a row is a library.

**The exception:** the Apple apps ignored `libraries` and so showed no library
rows whatever the layout said. They now follow the layout like every other
client, so a person on the standard Home sees a row per local library on Apple
until they set those libraries to Off or Shortcut.

## 4. Editors

The same on every client, in the client's own idiom:

- **Rows**: every visible-or-hidden built-in (including Shortcuts), custom row
  and library whose place is Row, with reorder and Show. Turning Show off on a
  library row sets it to Off.
- **Libraries**: "Set all libraries to Off / Shortcut / Row", then each
  library grouped "On this server" and "From {source}", each with the
  three-way choice. Then "In the Shortcuts row": the current shortcuts with
  reorder and remove, and "Add a shortcut" offering the destinations and
  custom rows not yet in it.
- Save writes `PUT /home/layout`; Reset is `DELETE /home/layout`.
- Web keeps everything it had (Add a row, Manage tags, Save as household
  default). The apps do not get the tag-rule row editor or the household
  default in this work; those stay on web.

Phone and tablet present the editor as a sheet opened from a Customize button
on Home. TV presents it full screen, opened from the same place: Up/Down move
between libraries, Left/Right change the focused library's place.

## 5. Web Libraries page

Web's "Shared libraries" page becomes **Libraries** (`#/libraries`; `#/shared`
stays as an alias): "On this server" with a card per local library, then
"Shared with you" with what the shared page showed. The nav item is renamed.
