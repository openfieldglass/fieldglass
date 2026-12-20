#!/usr/bin/env python3
"""Fail when `extension/src/native.ts` drifts from what napi-rs generates.

    python3 tools/check_native_declarations.py

`extension/src/native.ts` declares the native module's shapes **by hand**, and
napi-rs generates the same shapes into `extension/bin/index.d.ts` on every
`napi build`. Two statements of one interface, and nothing compared them — so a
method added on the Rust side and forgotten in TypeScript is invisible until a
call site needs it, and a field whose optionality was mistyped is invisible until
it is `undefined` at runtime.

Both have happened. #659 added four methods to `ZarrHandle` and declared none of
them; the omission surfaced only because a throwaway assignability check was
written for another reason.

**Six properties, and only six.** This is a drift gate, not a TypeScript parser:

1. **No generated *method* is missing.** Every method on a generated class has a
   declaration, because a method the extension cannot call is a capability that
   silently is not there — #659 added four to `ZarrHandle` and declared none.

   **Object *fields* are deliberately partial and are not checked for
   completeness.** A hand-written object type is a view, and declaring a field
   nothing reads is declaring a shape nothing uses. The reverse is not checked
   either — `native.ts` also declares the loader, the webview payloads and
   the map pipeline's target types, none of which napi generates as interfaces.

2. **Every field that *is* declared agrees, optionality and `| null`
   included** — on a `#[napi(object)]`, which is what napi generates an
   interface for. A plain `#[napi(object)]` maps a Rust `None` to JavaScript
   `undefined` and generates `field?: T`; one marked `use_nullable = true`
   writes `null` and generates `field: T | null`. A hand-written declaration
   that says the other one type-checks and then fails *open*: a
   `field: T | null` over an `undefined` passes every `!== null` guard, which is
   how a grid-less GRIB1 spectral message crashed the editor with
   `undefined.toFixed()` (#288, fixed in #289). That is the one bug this file
   exists to make impossible.

   The API's own types are the other kind (#574). The addon returns them
   through serde (`#[napi(ts_return_type = "MessageInfo")]` over a
   `serde_json::Value`), which keeps every key and writes `null` for `None`, so
   their declarations are `field: T | null` and are *generated* from the Rust
   schema into `extension/src/api.generated.ts` rather than written here.
   napi emits no interface for them, so property 2 never sees them.

3. **Every type a generated signature names is declared somewhere.** A
   `ts_return_type` puts a name into `index.d.ts` that napi does not declare
   itself; it must be one `api.generated.ts` exports, or the method's return
   type is a name nothing defines — which `skipLibCheck` would let through.

4. **No object the addon returns leaves a key out.** The wire contract is that
   every key of a returned object is present and a field with nothing to report
   is `null` (#574, decided 2026-09-29), on both hosts. A generated interface
   with an optional (`?`) field is a `#[napi(object)]` without
   `use_nullable = true`, so it breaks that contract whatever `native.ts` says.
   The objects a caller *sends* are the exception — leaving a key out of an
   option object means "the default" — and they are named in `INPUT_OBJECTS`,
   each with its reason.

Types beyond optionality are compared only after normalizing the spellings the
two generators legitimately differ on (`Array<T>` against `T[]`); anything else
is reported, because a silent type divergence is the third way these two files
can disagree.

5. **A field the addon copies from the engine is not dropped (#1806).** The
   addon's `LineResult`, `ProbeResult` and `engine_options` copy the umbrella's
   `Line`, `render::PixelProbe` and `RenderOptions` field by field. Those are
   `#[non_exhaustive]`, so a field added there compiles in the addon and is
   silently dropped, while the browser host forwards it through serde. Each
   mirror's field names are compared against the umbrella struct's, with the
   known differences in `MIRRORS`, each with its reason; an entry that stops
   being a difference is reported as stale.

6. **A declared method's signature agrees with the generated one (#2224).**
   Property 1 only asks that a method exist; this asks that its parameters and
   return type match, for every class method (against `X` and `XCtor`, and what
   they extend) and every module function (against `FieldglassNative`). A
   parameter added in Rust and forgotten in TypeScript type-checks, because the
   extension's `ARITY` table is held to native.ts and not to the addon, and
   fails only where a call site passes the new argument. The rules:

   - The parameter *count*, each parameter's *name* and its *optionality* (`?`)
     must match exactly, in order. A rest parameter is compared like any other.
   - Each type is compared after normalizing only what the two generators
     spell differently: `Array<T>` is `T[]`; `'a'` is `"a"`; whitespace is collapsed; the
     members of a top-level union are compared as a set, so their order does
     not matter; and on an *optional* parameter `undefined` is dropped from the
     union, because `x?: T | undefined | null` (napi) and `x?: T | null`
     (native.ts) both say "absent, `undefined`, or `null`". On a required
     parameter `undefined` is kept, so a required `T | undefined` against a
     required `T` is reported.
   - The return type is compared the same way, without dropping `undefined`.
   - Nothing else is relaxed: no narrowing is allowed (unlike property 2's
     string literal unions), since a narrowed parameter lets a caller pass a
     value the addon rejects.
   - Both files are parsed by a bracket-balanced scan, not a TypeScript
     parser, so a signature may span lines on the hand-written side. A
     signature the scan cannot read is reported, never skipped. Free functions
     are compared only when both sides declare them: a function native.ts does
     not declare is not drift (a view, as in property 1).

**It cannot pass vacuously.** A missing `index.d.ts` is an error naming the build
command, not a skip: a gate that quietly passes when its input is absent is worse
than no gate. That is also why this runs in CI's extension job, after the addon is
built, rather than at the commit stage where no addon exists.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
GENERATED = REPO / "extension" / "bin" / "index.d.ts"
HANDWRITTEN = REPO / "extension" / "src" / "native.ts"
# The API's wire types, generated from the Rust schema (#574).
API_GENERATED = REPO / "extension" / "src" / "api.generated.ts"

# Names a generated signature may use without anything in the repo declaring
# them: the language's and Node's own.
GLOBAL_TYPES = {
    "AbortSignal",
    "Array",
    "Buffer",
    "Float32Array",
    "Float64Array",
    "Int32Array",
    "Promise",
    "Record",
    # `[Symbol.dispose]`, which the addon sets on each class (#1073).
    "Symbol",
    "Uint8Array",
    "Uint32Array",
}

# Spellings the two sides legitimately differ on. Left is what napi generates.
TYPE_ALIASES: dict[str, str] = {
    # napi-rs writes the generic form; the hand-written file uses the shorthand.
    "Array<": "[]",
}

# Generated names `native.ts` deliberately does not declare, with the reason.
# An entry here is a hole in property 1, so each needs one.
IGNORED_GENERATED: dict[str, str] = {}

# Fields the hand-written file declares differently from what napi generates,
# knowingly. **This is a ratchet, not an exemption**: the check fails when a field
# diverges without being listed, *and* when a listed field stops diverging, so an
# entry cannot outlive the debt it records.
#
# Empty since #574. It held the 23 `MessageMeta` fields typed `T | null` where
# napi generated `T?`; `MessageMeta` is gone, the extension reads the API's
# `MessageInfo` instead, and every object the addon returns now writes `null`.
# Adding an entry means a declaration that disagrees with the runtime again —
# the #288 shape — so it wants a reason as good as that one had.
KNOWN_NULLABLE: set[str] = set()

# Generated objects a caller *sends* rather than receives, which property 4
# exempts: an option object's absent key means "use the default", so `field?: T`
# is the right declaration for it. Each needs its reason, and an entry napi no
# longer generates is reported as stale.
INPUT_OBJECTS: dict[str, str] = {
    "AsyncOptions": (
        "the last argument of every *Async method (#1085); callers send it, and "
        "an absent signal means none"
    ),
    "RenderOptions": (
        "the picker state the panel sends to every render, overlay, contour and "
        "probe call; an omitted field is the renderer's default"
    ),
    "ContourSpacing": (
        "the contour call's spacing (#1073); an omitted interval picks the "
        "automatic levels"
    ),
    "VectorPair": (
        "the two messages an arrows call draws (#1073); an omitted spacing or "
        "frame takes the default or the pair's own"
    ),
}


NAPI_LIB = REPO / "crates" / "fieldglass-napi" / "src" / "lib.rs"
API_RS = REPO / "crates" / "fieldglass" / "src" / "api.rs"
CORE_OVERLAY_RS = REPO / "crates" / "fieldglass-core" / "src" / "overlay.rs"
RENDER_RS = REPO / "crates" / "fieldglass" / "src" / "render.rs"

# Property 5. Each mirror is (addon struct, addon file, umbrella struct, umbrella
# file, fields only the umbrella has, fields only the addon has). Every
# exception carries its reason, and one that stops being true is reported.
MIRRORS: dict[str, dict] = {
    "LineResult": {
        "napi_file": NAPI_LIB,
        "napi": "LineResult",
        "engine": "Line",
        "engine_file": API_RS,
        "engine_only": {"stats": "flattened into `min` and `max`; the `Stats` row holds those to `Stats`"},
        "napi_only": {
            "min": "the flattened `stats.min`",
            "max": "the flattened `stats.max`",
        },
    },
    "Stats": {
        "napi_file": NAPI_LIB,
        "napi": "LineResult",
        "napi_fields": ["min", "max"],
        "engine": "Stats",
        "engine_file": API_RS,
        "engine_only": {
            "valid_count": (
                "not forwarded by the addon: `LineResult` has no count. The browser "
                "host gets it through serde"
            ),
        },
        "napi_only": {},
    },
    "ProbeResult": {
        "napi_file": NAPI_LIB,
        "engine": "PixelProbe",
        "engine_file": RENDER_RS,
        "engine_only": {
            "method": "carried as provenance.method, beside the cell and the fields it read (#1973)",
        },
        "napi_only": {
            "full_detail_value": "only the GRIB stream's probe knows the message behind the raster",
            "full_detail_truncation": "only the GRIB stream's probe knows the message behind the raster",
            "provenance": "each handle knows the fields behind the raster and how they came from the file (#1973)",
        },
    },
    "RenderOptions": {
        "napi_file": NAPI_LIB,
        "engine": "RenderOptions",
        "engine_file": RENDER_RS,
        "engine_only": {},
        "napi_only": {},
    },
    "SpectralTruncation": {
        "napi_file": NAPI_LIB,
        "engine": "SpectralTruncation",
        "engine_file": API_RS,
        "engine_only": {},
        "napi_only": {},
    },
    "CombineOpInfo": {
        "napi_file": NAPI_LIB,
        "engine": "CombineOpInfo",
        "engine_file": API_RS,
        "engine_only": {},
        "napi_only": {},
    },
    "ProjectedOverlay": {
        "napi_file": NAPI_LIB,
        "engine": "ProjectedPolylines",
        "engine_file": CORE_OVERLAY_RS,
        "engine_only": {},
        "napi_only": {},
    },
    "ProjectedVectors": {
        "napi_file": NAPI_LIB,
        "engine": "VectorArrows",
        "engine_file": RENDER_RS,
        "engine_only": {"runs": "split into `xy` and `seg_lengths`"},
        "napi_only": {
            "xy": "`runs.xy`",
            "seg_lengths": "`runs.seg_lengths`",
            "pairing": "the caller's `VectorPairing`, passed to `from_arrows` beside the arrows",
            "frame_basis": "the caller's `VectorFrame::basis`, passed to `from_arrows` beside the arrows",
            "frame_note": "the caller's `VectorFrame::note_on` the arrows' grid, passed to `from_arrows`",
        },
    },
}

# `engine_options` sets these through `RenderOptions::new`, not by assignment.
ENGINE_OPTIONS_BY_CONSTRUCTOR = {"projection", "resampling"}


def strip_rust_comments(text: str) -> str:
    """Remove `//` and `/* */` comments, leaving string literals whole.

    `#[doc = "see https://x"]` holds a `//` that is not a comment.
    """
    out: list[str] = []
    i, n = 0, len(text)
    while i < n:
        two = text[i : i + 2]
        if text[i] == '"':
            j = i + 1
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            out.append(text[i : j + 1])
            i = j + 1
        elif two == "//":
            while i < n and text[i] != "\n":
                i += 1
        elif two == "/*":
            end = text.find("*/", i + 2)
            i = n if end < 0 else end + 2
        else:
            out.append(text[i])
            i += 1
    return "".join(out)


def struct_fields(source: str, name: str) -> list[str] | None:
    """The `pub` field names of `pub struct name { … }`, or None if not found.

    Read from the Rust text: the umbrella types are `#[non_exhaustive]`, so no
    Rust test outside their crate can destructure them exhaustively.
    """
    m = re.search(rf"^[ \t]*pub struct {re.escape(name)}\b[^{{;]*\{{", source, re.MULTILINE)
    if not m:
        return None
    depth, i = 1, m.end()
    while depth and i < len(source):
        depth += {"{": 1, "}": -1}.get(source[i], 0)
        i += 1
    body = strip_rust_comments(source[m.end() : i - 1])
    # Depth-0 only: a field's type may hold braces, and a `pub` inside them is not a field.
    fields, level, line = [], 0, ""
    for ch in body:
        if ch in "{(<[":
            level += 1
        elif ch in "})>]":
            level -= 1
        if level == 0 and ch == ",":
            fields.append(line)
            line = ""
        else:
            line += ch
    fields.append(line)
    out = []
    for f in fields:
        fm = re.search(r"\bpub\s+([A-Za-z_][A-Za-z0-9_]*)\s*:", f)
        if fm:
            out.append(fm.group(1))
    return out


def check_mirrors(mirrors: dict[str, dict] | None = None) -> list[str]:
    """Property 5: each addon mirror carries every field of the struct it copies."""
    problems: list[str] = []
    for label, spec in (MIRRORS if mirrors is None else mirrors).items():
        name = spec.get("napi", label)
        napi = struct_fields(spec["napi_file"].read_text(encoding="utf-8"), name)
        engine = struct_fields(spec["engine_file"].read_text(encoding="utf-8"), spec["engine"])
        # A sub-mirror compares a subset, but a stale exception is judged against
        # every field the addon struct has, so `LineResult.valid_count` appearing
        # retires the Stats row's "not forwarded" entry.
        napi_all = napi
        if napi is not None and "napi_fields" in spec:
            napi = [f for f in napi if f in spec["napi_fields"]]
        if not napi or not engine:
            problems.append(
                f"mirror `{label}`: found no fields in `{name}` ({shown(spec['napi_file'])}) "
                f"or in `{spec['engine']}` ({shown(spec['engine_file'])}); the check "
                "measures nothing"
            )
            continue
        for field in engine:
            if field not in napi and field not in spec["engine_only"]:
                problems.append(
                    f"{spec['engine']}.{field} has no `{name}.{field}`: the addon drops it "
                    f"(#1806). Copy it, or list it in MIRRORS[{label}] with the reason it is not"
                )
        for field in napi:
            if field not in engine and field not in spec["napi_only"]:
                problems.append(
                    f"{name}.{field} is not a field of `{spec['engine']}`. List it in "
                    f"MIRRORS[{label}] with its reason, or the engine renamed it (#1806)"
                )
        for side, kind, other in (("engine_only", engine, napi_all), ("napi_only", napi, engine)):
            for entry in spec[side]:
                if entry not in kind or entry in other:
                    problems.append(
                        f"MIRRORS[{label}].{side} lists `{entry}`, which is no longer a "
                        "difference; delete the stale entry (#1806)"
                    )
    return problems


def check_engine_options(napi_source: str | None = None) -> list[str]:
    """Every `RenderOptions` field is assigned in `engine_options` (#1806).

    The field comparison cannot see a field that exists on both structs and is
    never copied; this reads the conversion's body for `engine.<field> =`.
    """
    source = napi_source if napi_source is not None else NAPI_LIB.read_text(encoding="utf-8")
    fields = struct_fields(source, "RenderOptions")
    m = re.search(r"^fn engine_options\b[^{]*\{", source, re.MULTILINE)
    if not fields or not m:
        return ["found no `RenderOptions` fields or no `fn engine_options`; the check measures nothing"]
    end = source.find("\n}\n", m.end())
    body = strip_rust_comments(source[m.end() : end])
    return [
        f"engine_options never assigns `engine.{f}`: the addon drops `RenderOptions.{f}` (#1806)"
        for f in fields
        if f not in ENGINE_OPTIONS_BY_CONSTRUCTOR and not re.search(rf"\bengine\.{f}\s*=(?!=)", body)
    ]


def strip_comments(text: str) -> str:
    """Remove `/** … */` and `// …`, so a type named in prose is not a member."""
    text = re.sub(r"/\*.*?\*/", "", text, flags=re.DOTALL)
    return re.sub(r"//[^\n]*", "", text)


EXTENDS_RE = re.compile(
    r"export interface (?P<name>[A-Za-z_][A-Za-z0-9_]*)\s+extends\s+(?P<bases>[^{]+)\{"
)


def extends(text: str) -> dict[str, list[str]]:
    """Interface name -> the interfaces it extends.

    Followed when collecting hand-written members, because an inherited method
    *is* declared — `ZarrHandle extends SlicePanelHandle` was how #659 avoided
    writing eight signatures twice, before the one `Handle` (#1073), and a
    checker that ignored it would demand the duplication it exists to prevent.
    """
    out: dict[str, list[str]] = {}
    for m in EXTENDS_RE.finditer(text):
        out[m.group("name")] = [b.strip() for b in m.group("bases").split(",") if b.strip()]
    return out


def blocks(text: str, pattern: str) -> dict[str, str]:
    """Body of each `pattern`-introduced brace block, by name.

    Brace-counted rather than regex-terminated: a member whose type contains a
    brace (an inline object) would otherwise end the block early and silently
    shorten what is compared.
    """
    out: dict[str, str] = {}
    for m in re.finditer(pattern, text):
        name = m.group("name")
        i = text.index("{", m.end() - 1) if "{" not in m.group(0) else m.start() + m.group(0).index("{")
        depth = 0
        for j in range(i, len(text)):
            if text[j] == "{":
                depth += 1
            elif text[j] == "}":
                depth -= 1
                if depth == 0:
                    out[name] = text[i + 1 : j]
                    break
    return out


MEMBER_RE = re.compile(
    r"^\s*(?P<static>static\s+)?(?P<name>[A-Za-z_][A-Za-z0-9_]*)\s*"
    r"(?P<optional>\?)?\s*(?P<call>\()?",
    re.MULTILINE,
)


def members(body: str) -> dict[str, bool]:
    """Member name -> whether it is optional.

    A method is never "optional" in the sense that matters here; only a field's
    `?` is compared, because that is what encodes `Option`.
    """
    out: dict[str, bool] = {}
    for m in MEMBER_RE.finditer(body):
        name = m.group("name")
        if name in {"static", "readonly", "declare"}:
            continue
        # A member is a field or a method; both are named at the start of a line.
        out[name] = bool(m.group("optional"))
    return out


def _closes(text: str, i: int) -> bool:
    """Whether `text[i]` closes a bracket (`>` of an `=>` does not)."""
    return text[i] in ")]}" or (text[i] == ">" and text[i - 1] != "=")


def _balanced_end(text: str, open_at: int) -> int | None:
    """Index just past the bracket that closes the one at `open_at`, or None."""
    depth = 0
    for j in range(open_at, len(text)):
        if text[j] in "([{<":
            depth += 1
        elif _closes(text, j):
            depth -= 1
            if depth == 0:
                return j + 1
    return None


def split_top_level(text: str, sep: str) -> list[str]:
    """`text` split at `sep` outside any bracket."""
    out, depth, cur = [], 0, ""
    for i, ch in enumerate(text):
        if ch in "([{<":
            depth += 1
        elif _closes(text, i):
            depth -= 1
        if depth == 0 and ch == sep:
            out.append(cur)
            cur = ""
        else:
            cur += ch
    out.append(cur)
    return out


def normalize_type(ty: str, optional: bool = False) -> str:
    """A type in the one spelling both generators are compared in (property 6)."""
    ty = re.sub(r"\s+", " ", ty).strip()
    # `'a'` and `"a"` are one string literal type.
    ty = re.sub(r"'([^'\\\"]*)'", r'"\1"', ty)
    while True:
        spelled = re.sub(
            r"Array<(?P<inner>[^<>]+)>",
            # `Array<A | B>` is `(A | B)[]`, not `A | B[]`.
            lambda m: (f"({m['inner']})[]" if len(split_top_level(m["inner"], "|")) > 1 else f"{m['inner']}[]"),
            ty,
        )
        if spelled == ty:
            break
        ty = spelled
    members = {re.sub(r"\s+", " ", m).strip() for m in split_top_level(ty, "|")}
    if optional:
        members.discard("undefined")
    return " | ".join(sorted(members))


PARAM_RE = re.compile(
    r"^(?P<rest>\.\.\.)?(?P<name>[A-Za-z_][A-Za-z0-9_]*)(?P<optional>\?)?\s*:\s*(?P<type>.+)$",
    re.DOTALL,
)

Signature = tuple[list[tuple[str, bool, str]], str]


def parse_signature(text: str, open_at: int) -> Signature | None:
    """`(params, return type)` of the signature whose `(` is at `open_at`.

    Each parameter is `(name, optional, normalized type)`. None when the text is
    not a signature this scan can read.
    """
    end = _balanced_end(text, open_at)
    if end is None:
        return None
    params = []
    for raw in split_top_level(text[open_at + 1 : end - 1], ","):
        if not raw.strip():
            continue
        m = PARAM_RE.match(raw.strip())
        if not m:
            return None
        optional = bool(m.group("optional"))
        params.append(
            (
                ("..." if m.group("rest") else "") + m.group("name"),
                optional,
                normalize_type(m.group("type"), optional),
            )
        )
    rest = text[end:].lstrip()
    if not rest.startswith(":"):
        return None
    # The return type runs to the `;` or newline outside any bracket.
    ret, depth = "", 0
    for i, ch in enumerate(rest[1:], 1):
        if ch in "([{<":
            depth += 1
        elif _closes(rest, i):
            depth -= 1
        if depth == 0 and ch in ";\n" and ret.strip():
            break
        ret += ch
    return params, normalize_type(ret)


SIGNATURE_RE = re.compile(r"^\s*(?:static\s+)?(?P<name>[A-Za-z_][A-Za-z0-9_]*)\s*\(", re.MULTILINE)


def signatures(body: str) -> dict[str, Signature | None]:
    """Method name -> its parsed signature (None if unreadable), for a block body."""
    return {
        m.group("name"): parse_signature(body, m.end() - 1) for m in SIGNATURE_RE.finditer(body)
    }


def show_signature(sig: Signature) -> str:
    params, ret = sig
    return "(" + ", ".join(f"{n}{'?' if o else ''}: {t}" for n, o, t in params) + f"): {ret}"


def compare_signatures(label: str, gen: Signature | None, hand: Signature | None) -> list[str]:
    """Property 6 for one method: the problems between two parsed signatures."""
    if gen is None or hand is None:
        side = "index.d.ts" if gen is None else "native.ts"
        return [
            f"{label}: the signature in {side} could not be read, so its parameters were "
            "not compared (property 6 never skips)"
        ]
    problems = []
    (gp, gr), (hp, hr) = gen, hand
    if len(gp) != len(hp):
        problems.append(
            f"{label}: napi generates {len(gp)} parameter(s) and native.ts declares {len(hp)} "
            f"(generated `{show_signature(gen)}`, declared `{show_signature(hand)}`)"
        )
    else:
        for (gn, go, gt), (hn, ho, ht) in zip(gp, hp):
            if gn != hn:
                problems.append(f"{label}: napi names parameter `{gn}` where native.ts has `{hn}`")
            elif go != ho:
                problems.append(
                    f"{label}({gn}): napi generates it {'optional' if go else 'required'} and "
                    f"native.ts declares it {'optional' if ho else 'required'}"
                )
            elif gt != ht:
                problems.append(f"{label}({gn}): napi generates `{gt}` and native.ts declares `{ht}`")
    if gr != hr:
        problems.append(f"{label}: napi returns `{gr}` and native.ts declares `{hr}`")
    return problems


def field_types(body: str) -> dict[str, str]:
    """Field name -> its normalized type, for the non-method members."""
    out: dict[str, str] = {}
    for line in body.splitlines():
        m = re.match(
            r"\s*(?P<name>[A-Za-z_][A-Za-z0-9_]*)\s*\??\s*:\s*(?P<type>.+?)\s*;?\s*$", line
        )
        if not m:
            continue
        ty = m.group("type").strip().rstrip(",;")
        # `Array<T>` and `T[]` are the same type, spelled two ways — including
        # inside a union, which is where a nullable array puts it.
        while True:
            spelled = re.sub(r"Array<(?P<inner>[^<>]+)>", r"\g<inner>[]", ty)
            if spelled == ty:
                break
            ty = spelled
        out[m.group("name")] = ty
    return out


def inherited_chain(name: str, graph: dict[str, list[str]]) -> list[str]:
    """`name` and every interface it extends, transitively."""
    seen: list[str] = []
    stack = [name]
    while stack:
        at = stack.pop()
        if at in seen:
            continue
        seen.append(at)
        stack.extend(graph.get(at, []))
    return seen


def shown(path: Path) -> str:
    """A path for a message: repo-relative when it is in the repo, else as given.

    The self-test points these at a temporary directory, and `relative_to` raises
    there — so a checker that only formatted repo paths could not be tested.
    """
    try:
        return str(path.relative_to(REPO))
    except ValueError:
        return str(path)


def check() -> list[str]:
    problems: list[str] = []
    if not GENERATED.is_file():
        return [
            f"{shown(GENERATED)} is missing, so nothing was compared. "
            "Build the addon first: `cd crates/fieldglass-napi && npx napi build "
            "--platform --release --target x86_64-unknown-linux-gnu --output-dir "
            "../../extension/bin`. This check does not skip — a gate that passes "
            "when its input is absent is worse than no gate."
        ]

    gen = strip_comments(GENERATED.read_text(encoding="utf-8"))
    hand = strip_comments(HANDWRITTEN.read_text(encoding="utf-8"))

    gen_classes = blocks(gen, r"export declare class (?P<name>[A-Za-z_][A-Za-z0-9_]*)\s*\{")
    gen_ifaces = blocks(gen, r"export interface (?P<name>[A-Za-z_][A-Za-z0-9_]*)\s*\{")
    hand_ifaces = blocks(
        hand, r"export interface (?P<name>[A-Za-z_][A-Za-z0-9_]*)(?:\s+extends\s+[^{]+)?\s*\{"
    )
    hand_extends = extends(hand)

    if not gen_classes or not gen_ifaces:
        problems.append(
            f"parsed no classes or no interfaces out of {shown(GENERATED)} — "
            "the generated shape changed and this checker stopped measuring anything"
        )
        return problems

    # --- 1. A generated class's methods are declared somewhere by hand --------
    #
    # A class arrives split in two: instance methods on `X`, and the static
    # constructors on `XCtor`, because TypeScript cannot state both on one
    # interface the way a class does.
    compared_methods = 0
    generated_methods = sum(
        len(signatures(body)) for n, body in gen_classes.items() if n not in IGNORED_GENERATED
    )
    for name, body in gen_classes.items():
        if name in IGNORED_GENERATED:
            continue
        declared: dict[str, bool] = {}
        for candidate in (name, f"{name}Ctor"):
            for iface in inherited_chain(candidate, hand_extends):
                if iface in hand_ifaces:
                    declared.update(members(hand_ifaces[iface]))
        if not declared:
            problems.append(
                f"napi generates class {name}, and native.ts declares neither "
                f"`{name}` nor `{name}Ctor`"
            )
            continue
        hand_sigs: dict[str, Signature | None] = {}
        for candidate in (name, f"{name}Ctor"):
            for iface in inherited_chain(candidate, hand_extends):
                if iface in hand_ifaces:
                    hand_sigs.update(signatures(hand_ifaces[iface]))
        for member, sig in signatures(body).items():
            if member in hand_sigs:
                compared_methods += 1
                problems += compare_signatures(f"{name}.{member}", sig, hand_sigs[member])
            elif member in declared:
                problems.append(
                    f"{name}.{member} is declared in native.ts in a form property 6 cannot "
                    "read (a property, getter, generic or optional method), so its "
                    "parameters were not compared; declare it as `name(params): Type`"
                )
        for member in members(body):
            if member not in declared:
                problems.append(
                    f"{name}.{member} is generated by napi and not declared in "
                    f"native.ts — add it to `{name}` (or `{name}Ctor` if it is static)"
                )

    if generated_methods and not compared_methods:
        problems.append(
            f"index.d.ts has {generated_methods} class method(s) and property 6 compared none "
            "of them; the signature comparison measures nothing"
        )

    # --- 2. A generated object type's fields match, optionality included ------
    for name in sorted(set(INPUT_OBJECTS) - set(gen_ifaces)):
        problems.append(
            f"INPUT_OBJECTS names {name}, which napi no longer generates — the entry "
            "in tools/check_native_declarations.py is stale"
        )
    for name, body in gen_ifaces.items():
        if name in IGNORED_GENERATED:
            continue
        # --- 4. An object the addon returns leaves no key out -----------------
        if name not in INPUT_OBJECTS:
            for field, optional in members(body).items():
                if optional:
                    problems.append(
                        f"{name}.{field} is optional in index.d.ts, so the addon leaves "
                        "the key out when it has nothing to say; every object it returns "
                        "writes `null` instead (#574). Mark the `#[napi(object)]` "
                        "`use_nullable = true`, or name it in INPUT_OBJECTS if callers "
                        "send it rather than receive it"
                    )
        hand_body = hand_ifaces.get(name)
        if hand_body is None:
            problems.append(f"napi generates interface {name}, and native.ts does not declare it")
            continue
        gen_members, hand_members = members(body), members(hand_body)
        gen_types, hand_types = field_types(body), field_types(hand_body)
        for field, optional in gen_members.items():
            qualified = f"{name}.{field}"
            if field not in hand_members:
                # Not drift: a hand-written object type is a *view* of the
                # generated one, and a narrower view is the point. See property 1.
                continue
            hand_ty = hand_types.get(field, "")
            known = qualified in KNOWN_NULLABLE
            diverges = optional != hand_members[field] or (optional and "null" in hand_ty)
            if known:
                # The ratchet's second direction: a listed field that has been
                # fixed must leave the list, or the list outlives the debt it
                # records and stops measuring anything.
                if not diverges:
                    problems.append(
                        f"{qualified} no longer diverges, so its KNOWN_NULLABLE entry in "
                        "tools/check_native_declarations.py is stale — delete it"
                    )
                continue
            if optional != hand_members[field]:
                problems.append(
                    f"{qualified}: napi generates it "
                    f"{'optional' if optional else 'required'} and native.ts declares it "
                    f"{'optional' if hand_members[field] else 'required'}"
                )
            if optional and "null" in hand_ty:
                problems.append(
                    f"{qualified} is typed `{hand_ty}` — this object leaves the key "
                    "out for a Rust `None`, so the field is `undefined`, never `null`, "
                    "and a `!== null` guard on it fails open (#288). Use `field?: T`."
                )
            gen_ty = gen_types.get(field, "")
            # A hand-written literal union where napi says `string` is a
            # *narrowing*: the Rust side returns one of a closed set and the
            # declaration says which, which is strictly more information. Not
            # drift, and not something to undo. The narrowing has to keep the
            # `| null` exactly as napi states it, though: a generated
            # `string | null` against a hand-written `"a" | "b"` would drop the
            # null the addon sends, and a `=== "a"`-style guard written against
            # that declaration never sees it — the #288 shape again.
            narrowing = (
                gen_ty.replace(" | null", "") == "string"
                and '"' in hand_ty
                and ("null" in gen_ty) == ("null" in hand_ty)
            )
            if gen_ty and hand_ty and not narrowing and gen_ty != hand_ty:
                problems.append(
                    f"{name}.{field}: napi generates `{gen_ty}` and native.ts declares "
                    f"`{hand_ty}`"
                )

    # --- 6b. Module functions: `export declare function f(...)` against ------
    # `FieldglassNative`, for the ones both sides declare.
    gen_funcs = {
        m.group("name"): parse_signature(gen, m.end() - 1)
        for m in re.finditer(
            r"^export declare function (?P<name>[A-Za-z_][A-Za-z0-9_]*)\(", gen, re.MULTILINE
        )
    }
    native_body = hand_ifaces.get("FieldglassNative", "")
    hand_funcs = signatures(native_body)
    if not native_body or not gen_funcs or not set(gen_funcs) & set(hand_funcs):
        problems.append(
            "native.ts has no `FieldglassNative`, index.d.ts no `export declare function`, or "
            "they share no module function; the function comparison measures nothing"
        )
    for fname, sig in gen_funcs.items():
        if fname in hand_funcs:
            problems += compare_signatures(fname, sig, hand_funcs[fname])

    # --- 3. A name a generated signature uses is declared somewhere -----------
    declared_by_napi = set(DECLARED_RE.findall(gen))
    exported_by_api = (
        set(DECLARED_RE.findall(strip_comments(API_GENERATED.read_text(encoding="utf-8"))))
        if API_GENERATED.is_file()
        else set()
    )
    # String literals first: a capitalized word inside `"…"` (a literal union
    # napi copies from a `ts_type`) names no type.
    code = re.sub(r""""(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'""", '""', gen)
    for used in sorted(set(TYPE_NAME_RE.findall(code)) - declared_by_napi - GLOBAL_TYPES):
        if used not in exported_by_api:
            problems.append(
                f"index.d.ts names `{used}`, which neither it nor {shown(API_GENERATED)} "
                "declares — a `ts_return_type` naming an API type that is not in the "
                "schema, or a generated file that is stale (python3 "
                "tools/gen_api_declarations.py)"
            )
    return problems


# `export interface X`, `export declare class X`, `export type X = …`, …
DECLARED_RE = re.compile(
    r"export\s+(?:declare\s+)?(?:const\s+)?(?:class|interface|type|enum|function|const)\s+"
    r"([A-Za-z_][A-Za-z0-9_]*)"
)
# A capitalized identifier, which in a declaration file is a type name.
TYPE_NAME_RE = re.compile(r"\b[A-Z][A-Za-z0-9_]*\b")


def main() -> int:
    mirror_problems = check_mirrors() + check_engine_options()
    if mirror_problems:
        print("the addon's mirrored types have drifted from the umbrella's (#1806):")
        for problem in mirror_problems:
            print(f"  - {problem}")
    problems = check()
    if mirror_problems and not problems:
        return 1
    if problems:
        print("native.ts has drifted from what napi-rs generates (#574):")
        for problem in problems:
            print(f"  - {problem}")
        return 1
    print("native.ts declarations match the generated ones.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
