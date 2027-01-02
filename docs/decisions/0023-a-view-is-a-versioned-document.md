# 0023 — A view is a versioned document

**Status:** Accepted (2026-12-14, owner: "Accept ADR as built"). #1528.
Every decision below is this design's, built in the same pull request.

## Context

ADR-0006 made the data a host gets back a plain, versioned contract: serde
DTOs in the `fieldglass` crate, a JSON Schema generated from them, and a
conformance suite each host runs. What a user *sees* had no such contract.
Since #1065 the VS Code extension saves each render panel's controls in a
record of its own (`extension/src/webview/render-panel/view-record.ts`,
version 1), which only that page reads. It was shaped like the ViewSpec #1528
planned, but the review of #2051 found what keeps it from being shared:

- Field B and the V component are message indexes stored as strings, and a
  slice panel's Field B is positional.
- `range.shown/filled`, `camera.shown/filled` and `colorUserSet` are page
  bookkeeping inside the groups a view would share.
- Every control value is a string.
- `projection.flipY` and `scale.log` are booleans where the API says
  `orientation` and `scaleMode`.
- `source.uri` is trusted, though a shared view is untrusted data, and the
  `file:` check did not look at the host.
- A saved message identity matched a message on a single shared field.

The issue asks for a ViewSpec all hosts read, Copy View as JSON, Save View, a
`.fgview.json` that reopens identically, PNG exports that carry the view and
name their source, and a migration for the version 1 records.

## Decisions

1. **The ViewSpec is a `fieldglass` wire type, version 2.** `ViewSpec` and
   its groups live in `crates/fieldglass/src/view.rs` behind a new `view`
   feature (on by default; the Node addon names it, the browser module
   does not yet). They follow ADR-0006's rules and are in the schema and
   the generated declarations. Version 2 continues the extension record's
   numbering, so one number line covers both and a reader can say which it
   has.

2. **The versioning rule.** Every document states `version`. Within a
   version a key may be added, a reader ignores keys it does not know, and a
   list of names (projections, colormaps, combine ops, scale modes) may grow
   but never shrink. Removing a key or changing what one means takes a new
   version. A writer does not keep the keys it does not know: a view read
   and written again holds only the reader's keys, since one it kept but
   could not check would be written as if it had been. That holds inside a
   message identity too: a key `MessageFingerprint` does not have for the
   identity's edition is dropped when the view is read (#2149), and so is
   a key an object within a field does not have, such as a surface's or a
   statistical step's (#2153). A reader
   refuses a
   newer version with `invalid_view` and `newerVersion` set, so a host says
   "update Fieldglass" rather than "damaged". A name the reader does not
   know is refused, naming the value, since reading it as a default would
   draw something else. The `fieldglass` key (the writer's version) decides
   nothing about whether a view is read, but when a view of this version is
   refused (an unknown name, kind or variant) and its writer is newer than
   the reader, the refusal names the writer in `newerWriter`, still as
   `invalid_view`, and says to update: the likely cause is a name the newer
   build added.

3. **Version 1 stays the extension's own record, and migrates in the
   extension.** The page keeps writing version 1 with `setState`: it holds
   the text each field showed and which ends the page filled, which a shared
   view should not. `viewSpecOf` moves a version 1 record to a ViewSpec and
   `recordOfView` moves one back. A record saved before #1065 already reads
   into version 1 (`fromLegacy`), so every record migrates through the same
   path. The Rust reader refuses version 1 with a reason that says so.

4. **Fields are named, never placed.** A GRIB message is named by its index
   and its `MessageFingerprint` (`identity`); the index only settles a tie
   between two messages of one identity. In Rust the identity is a
   `MessageIdentity`, an opaque type built from a `MessageFingerprint`
   (#2149). It is not a `MessageFingerprint` itself: read into one, a key a
   view left out would come back `null` and be compared, so a view saved
   before the fingerprint gained a key would no longer find its message,
   and the fingerprint's fields that are not optional would refuse a view
   that leaves them out, though `IDENTITY_KEYS` does not require them. A
   `MessageIdentity` keeps a left-out key left out, and its `matches`
   compares on the keys both sides have, as the extension's
   `sameFingerprint` does. Both apply that at every depth (#2153): a field
   that is an object is compared on the keys both have, and a list item by
   item when the two are as long. That leniency is only for keys added
   after a view could be saved: a statistical step saved before 0.6.2 gave
   it `incrementType`, `incrementUnit` and `increment` still finds its
   message. Every other key of a surface (`surfaceType`, `scaleFactor`,
   `scaledValue`) and of a step (`process`, `lengthUnit`, `length`) must be
   stated, `null` where the message has none, or the identity does not say
   which message it is: a surface of `{}`, or of its type alone, would
   match any level. A surface is an object or `null` and a step an object:
   one written as a list of its values, which serde would read, is
   refused, so no later reader has to go on reading that shape. A key a surface or step gains later joins the lenient
   list, and a test holds the two lists to the fingerprint's. A nested
   value is read through the fingerprint's own types, with nothing filled
   in, and written back cut to the keys the view stated, so a key that
   object does not have is dropped and none is added. No view type puts a `serde_json` type in the
   `fieldglass` API. A variable is named by its name,
   its map axes by dimension name, and its held steps by dimension name. A
   slice panel's Field B is a variable selection of the same kind, not a
   list of positions. The arrows' u and v components are named the same way
   (#1048): messages, or on a slice panel their variables at the steps the
   map holds: a variable component's `y`, `x` and `indices` must equal the
   selection's, or the reader refuses the view naming the key, since arrows
   are drawn at the map's slice whatever a view says.
   `overlays.arrows.u` and `picked` were added within version 2,
   as decision 2 allows. A view without `u` draws the field shown as u, as
   every view written before them did. `picked` says whether the user chose
   the pair, which a host keeps when the view steps to another field, or
   whether the host started on it, so it steps with the field.
   The map layers and the arrows are named as the extension's theme colors
   that draw them are (`fieldglass.mapCoastlines`, `fieldglass.mapArrows`):
   `overlays.layers.coastlines` and `overlays.arrows` (#2149). The
   extension's page keeps its own ids, `coastline` and `vectors`, in the
   record of decision 3, and `viewSpecOf` and `recordOfView` map them, so a
   panel any earlier version saved restores its layers as it saved them.

5. **An identity has to say which parameter, level and time.** The reader
   refuses a message selection whose identity lacks any of
   `fieldglass::IDENTITY_KEYS` for its edition (GRIB1: table version,
   parameter, level type and octets, reference time, time unit, P1, P2,
   time range; GRIB2: discipline, parameter category and number, both
   surfaces, reference time, forecast unit and time). The extension's
   `sameFingerprint` requires the same keys on both sides before comparing,
   so one shared field no longer names a message. Fields beyond those are
   compared when both sides have them. A required key stated as `null` is
   refused like a missing one, with one exception the fingerprint itself
   makes: a GRIB2 message of a product template the reader does not parse
   has its parameter, surfaces and forecast unit and time all `null`, and
   its template's octets, which hold them, in `productOctets`. That shape
   is accepted whole and no other. The required list can only shrink within
   version 2: a key added to it would refuse views that read before.

6. **The rename rule.** The fingerprint's keys are keys of view version 2.
   Renaming or removing one is a new view version, as any key is. Two guards
   hold it: `identity_keys_are_fingerprint_keys` pins every key of both
   editions against real messages, and the TypeScript list is typed against
   the generated `MessageFingerprint`, so a Rust rename fails to compile in
   the extension rather than loosening the match. A unit test also holds the
   TypeScript list equal to the Rust one. Neither guard covers a fingerprint
   field outside the required list: renaming one loosens matching in the
   build that renames it (the old name and the new are each on one side
   only, so neither is compared), and only `tools/check_release_api.py`
   catches it, at release.

7. **Values are typed.** Numbers are numbers (`null` for an empty field),
   the scale is `scaleMode`, and the projection's orientation is
   `orientation`, both with the API's names. The center is the one the target
   reads: `centerLat`/`centerLon` for orthographic, `preset` and `centerLon`
   for polar stereographic, `centerLon` for the world targets. The other
   targets' fields are page state and are left out.

8. **A color is the user's, or `null`.** `colorUserSet` folds into the
   color: one the user picked is kept as `#rrggbb`, and `null` follows the
   theme. The `shown` and `filled` bookkeeping is not in the ViewSpec.

9. **The reader checks values.** Beyond names, `ViewSpec::check` refuses
   non-finite numbers, latitudes outside ±90, widths, spacings, intervals and
   speeds that are not above zero, colors that are not `#rrggbb`, a source
   URI that is empty or only white space, a variable's `y` or `x` that is
   empty, a manual window with only some of its four edges, one whose
   `latMin` is not below its `latMax`, or whose two longitudes are equal or
   a whole turn or more apart with `lonMax` below `lonMin`, a manual range
   whose `min` is not below its `max`, and a compare op that is not a
   `CombineOp` (#2149 added the blank URI, the empty axis and the inverted
   ends; #2153 the equal ends and the longitudes; #2791 the partial window
   and the date line). The window is held as `RenderOptions` holds its
   Bounds box: all four edges or none (#2766), and a `lonMin` above
   `lonMax` is a window across the antimeridian (#2695), so `179` to
   `-179.5` is the window `179` to `180.5`. #2791 made both changes before
   0.7.0, the first release that writes a view. `RenderOptions` refuses a
   Bounds latitude past a pole too, in the words the view uses, from one
   function both ask (#2810). The check holds only the rules every target
   that draws the window shares. A target's own limit is not one: a band
   wholly outside Web Mercator's ±85.0511° is read, since the same camera
   draws on Equirectangular, and the renderer refuses it on Web Mercator.
   The view refuses a `projection.centerLat` past a pole on every target,
   while the renderer reads, and refuses, a center latitude only on
   Orthographic; the other targets ignore it. From 0.7.0 on, version 2
   may loosen these rules, since a reader that takes more refuses no view
   it took before; it can't tighten them. Each key a message identity
   states must hold the type
   `MessageFingerprint` gives that field for the edition, checked by
   reading it into one, or the view is refused as `invalid_view` naming the
   key, or the key or item within it, that is wrong, in plain words:
   `selection.identity.parameterCategory holds the text "1", where a grib2
   message has a whole number from 0 to 255`. `write_view` runs the same
   check, so a file Fieldglass writes always opens.

10. **A source URI is untrusted.** A view names its source by URI, or by a
    path relative to the view file. Save View writes a relative path when the
    source is in the view's folder or below it, so a folder holding both can
    be moved; a file beside the view is written `./name`. Opening a view resolves the path against the view's folder,
    then holds the result to the allowlist a restored panel uses: `file:`
    only, with no host other than empty or `localhost`. `vscode-remote:` is
    dropped from that list: in a remote window the extension sees the
    remote's files as `file:`, so it never occurred. Past the allowlist, a
    view may name any regular file on this machine, and is checked with a
    `stat` before it is read: a folder, a device such as `/dev/zero` (read
    without end) or a FIFO (whose read waits for a writer) is refused. No
    prompt asks before a view opens its file: opening a file only reads and
    draws it, which is what opening the file by hand does, and a view can
    name nothing the user could not open themselves. The allowlist keeps it
    off the network and other extensions' schemes, which is where a read
    could do more than that.

    An exported PNG names its source differently, because a picture is
    shared more than a view file is: `./name` beside the PNG, relative to
    the PNG's folder (with `..` steps) when the two share a folder below the
    root of their drive, and by the file's name alone otherwise. It never carries an absolute path,
    which would carry the user's folder names, user name among them, with
    the picture. A name alone is read as the file of that name beside the
    view, which may be another file than the one it was drawn from: a GRIB
    message is still matched by its identity, but a variable only by its
    name. So Open View says, whenever a view names its file by name only,
    which file it opened. Because a file beside the view is `./name`, a bare
    name is only ever this fallback, and an ordinary Save View or export
    opened again shows no warning.

11. **The PNG chunk.** An export carries the ViewSpec as compact JSON in one
    uncompressed `iTXt` chunk with the keyword `fieldglass:view`, written
    just before `IEND` (ISO/IEC 15948 §11.3.4.5). A second export of the same
    PNG replaces the chunk; bytes after `IEND` are kept. A reader refuses two
    view chunks, a chunk that fails its CRC, and text that is not UTF-8, and
    calls a compressed chunk unsupported, and a compression flag other than
    0 or 1 damaged. The compression method of an uncompressed chunk is not
    read: the specification has a decoder ignore it (§11.3.4.5). A PNG with
    no view chunk has no view, which is not an error.

12. **The footer.** An exported PNG has a line under the map naming the
    file, the field (the heading), its level and time or slice (the line
    under the heading, less the file), the colormap with "reversed" and
    log₁₀ when set, and the Fieldglass version. The footer is one line, not
    cut: a long file or field name widens the exported canvas past the map
    to fit it.

13. **Hosts.** The Node addon binds `readView`, `writeView`, `pngWithView`
    and `viewInPng` and runs the conformance cases. The browser module
    builds without `view` and skips the three view ops with that reason, and
    its runner excuses `invalid_view`, which only those ops give, from the
    codes it must reach (checked: no bound op's case expects it, and none
    reached it); a follow-up binds them there and drops both. The schema still declares the ViewSpec types
    for every build, since they belong to no format feature.

14. **Conformance.** The suite gains `readView`, `viewInPng` and
    `pngWithView` cases over committed documents and PNGs
    (`tools/build_view_fixtures.py`), with each refusal once:
    newer, a newer writer, version 1, an unknown name, a short identity, a
    cut document, a cut PNG, a file that is not a PNG, a view chunk that is
    damaged, doubled, compressed or not UTF-8, and a view refused on its way
    into a PNG, and since #2149 an identity value of the wrong type, an
    empty map axis, a blank source URI, and an inverted manual window and
    range, and since #2153 a manual range with equal ends, a manual window
    with equal latitudes, and an identity whose surface is `{}` or states
    only its type, and since #2791 a manual window with an edge left out and
    one whose `lonMax` is a whole turn or more below its `lonMin`. The
    window whose `lonMin` is above its `lonMax`, refused from #2153, is read
    since #2791 as a window across the antimeridian, as is one written `179`
    to `-179.5`.
    The committed documents and PNGs are the append-only
    collection of saved views the design notes asked for: a new version adds
    files and never edits one. A test pins each by SHA-256 and requires every
    file in the folder to be pinned, and the builder writes only files that
    are missing and refuses to change one that is there. The collection
    starts at 0.7.0, the first release that writes a view: #2149 renamed two
    keys of version 2 before it shipped, and rebuilt the files and their
    pins once, which no released build could notice; #2153, also before
    0.7.0, added a key a surface does not have to `extra_keys`. That was the
    last edit to a committed file before 0.7.0.

15. **What the ViewSpec does not hold yet.** A content hash of the field as
    its identity was considered and left out: it would need the values
    decoded before a view could say which field it names, and the fingerprint
    already names a message without them. The page's drawer, list and kept
    picture stay page state.

## Consequences

- A view copied from one panel opens in another, in another window, or on
  another machine with the same file beside it.
- The extension's own record can change shape without touching the shared
  form, and the shared form can grow without touching the page.
- A version 1 record with a message identity from before a fingerprint field
  was required (none today) would not match; it opens asking for a pick, as
  a panel does whose file changed.
- The browser module cannot read views until it binds them.
