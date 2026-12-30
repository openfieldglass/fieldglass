#!/usr/bin/env python3
"""Fail when the npm API or the extension's contributions break against a tag (#1871).

    python3 -I tools/check_release_api.py --baseline v0.6.1

`cargo semver-checks` holds the published crates to the last release. Two
public surfaces it cannot see are held here, each read from the working tree
and from `git show <baseline>:<file>`:

* **The host API schema**, `crates/fieldglass/schema/api.schema.json`. The
  `@fieldglass/wasm` declarations are generated from it
  (`tools/gen_api_declarations.py`), and `fieldglass-wasm` is `publish = false`,
  so semver-checks skips it. The conventions' npm rule: output types may gain
  fields, input types only optional ones; nothing is removed, renamed or
  narrowed.
* **The extension's `contributes`** in `extension/package.json`. A patch
  renames or removes no setting key or command id.
* **The functions, classes and methods of `@fieldglass/wasm`** (#1914), read
  from the `#[wasm_bindgen]` source in `crates/fieldglass-wasm/src`, with no
  build at the tag; the TypeScript names `RENAMES` in
  `tools/gen_api_declarations.py` gives schema types; and the fields of the
  interfaces the crate writes out in a `typescript_custom_section`.

The baseline is the tag the *Public API* job measures against, printed by
`python3 -I tools/semver_ci.py baseline`, and CI passes it in. There is no
exception list, as the semver job has none. The job's other input is
mirrored too: when `tools/semver-release-type` lets the next release break
(`minor` while the workspace major is 0, `major` from 1.0), each break is
printed as a warning and the run passes; otherwise a break fails it.

**Which schema types are input.** The schema does not say. Two things in the
source do, and the script reads both from the baseline and from the working
tree and takes the union of each:

* `SENT` in `crates/fieldglass/tests/api_rules.rs`: the types read with the
  deserialize contract, the option objects a host sends.
* The browser host's `unchecked_param_type`, `unchecked_optional_param_type`
  and `unchecked_return_type` attributes in `crates/fieldglass-wasm/src`:
  what `@fieldglass/wasm` takes and gives back. A parameter type is input even when it is not in `SENT`
  (`WindowRequest`), and one that is returned as well (`MessageInfo`,
  `PlanItem`, `PlanRange`, `Stats`) is passed back, so a key it gains must be
  optional there, as #1552 marks it with `x-fieldglass-added-in`.

A type is input when a `SENT` root or a parameter type reaches it through
`$ref`, and output when a caller can get it back (#1910): when a return
type, the type the host throws (what `throw` in the wasm crate's `lib.rs`
takes, `Error`), or a root of the schema's `x-fieldglass-feature-roots` that
is neither in `SENT` nor a parameter type reaches it. A root only a parameter
names, such as `WindowRequest`, is input alone, as API-diff tools judge a
request type; one that is also returned keeps both. A type both reach gets
both sets of rules, and so does one neither reaches. A name in a
`HAND_WRITTEN` interface counts as named where that interface is, so the
`ColorRange` of a returned `RenderedRaster` is returned. A name in an
attribute that is not a definition, a TypeScript builtin or one of the host's
own `HAND_WRITTEN` interfaces is an error. Taking the baseline's lists as well
means a PR cannot drop a type from one to loosen its check.

What fails, on the schema:

* a definition removed, or a root type moved out of the build it was in
  (`x-fieldglass-feature-roots`, which decides the npm entry that declares it);
* a property removed, from any type;
* a property newly required on an input type, and a property no longer
  required on an output type (a key a host could rely on being present);
* a value on an output type that may now be `null` where it could not be
  before (#1894, owner decision on #1871): a `type` list or an `anyOf` or
  `oneOf` branch that accepts `null`, a `null` enum value, or a branch that
  accepts any value. Each definition is compared on its own, so a `null`
  added inside a `$ref`'d definition is reported there, under the
  directions that reach it. A new enum value or variant on an output type
  passes: callers handle a value they don't know. The two spellings of one
  nullable type, `type: [X, "null"]` and `anyOf: [{type: X}, {type: "null"}]`,
  compare as equal: the `null` alternative keeps none of the array, number
  and object keywords a `type` list shares with `X`, as JSON Schema applies
  none of them to `null`;
* an array on an output type that may now be empty (#1910, the same #1871
  rule): `minItems` of 1 or more dropped, or lowered to 0. A lower `minItems`
  that stays 1 or more (2 to 1) passes: the array still has an element, and
  an output type may otherwise widen, as a raised `maxItems` or `maximum`
  passes;
* a narrowed type: a value the baseline schema accepted that the new one
  does not. That covers a removed enum value or `oneOf` variant, a dropped
  `null`, `number` to `integer`, a smaller integer format or bound, a tighter
  array length, a `$ref` to another definition, and `additionalProperties`
  turned off. A keyword it has no rule for (`exclusiveMinimum`, `multipleOf`)
  is an error rather than unchecked.

On `contributes`, what fails is a removed configuration key, a removed enum
value or type of a setting, a removed command id, custom editor `viewType`,
language id, color id, walkthrough id, or step id of a walkthrough kept by
`id` (#2617). VS Code looks those three up by exact string, and so does the
comparison; a changed default, title, description or media passes. A field
of a color, walkthrough or step that this script has no rule for fails,
`when` included. A custom editor kept by `viewType` fails when it drops a
`selector` `filenamePattern` or its priority is lowered (`default`, or unset,
to `option` or `explicit`; `option` to `explicit`; for the editor and for
diffs, read as current VS Code and as 1.85 read them). A language kept by
`id` fails when it drops an entry of `extensions`, `filenames` or
`filenamePatterns` (#1916). VS Code matches all of these case-insensitively,
and so does the comparison. A field of either that this script has no rule
for fails, as a `contributes` key does. A command id this extension owns
(`fieldglass.`) that a menu or
keybinding names counts as a public command id too. A `contributes` key this
script has no rule for fails on either side, so a new kind of contribution
gets a rule before it ships. Additions pass.

On the package's exports, each keyed by its JavaScript name (`js_name`, else
the Rust name; a method as `Class.method`), what fails is: an export removed
or renamed; one moved behind a `cfg` it was not behind (a feature build that
no longer has it), or changed between a method and a static one; an argument
removed, a new required argument, or an optional one made required; an
argument's type narrowed, which is a member of its TypeScript union the new
type does not accept (`T | null` to `T`, `boolean` to `Orientation`); and a
return type that may become empty (a new `null`, `undefined`, `void`, `any`
or `unknown` member, the #1871 rule) or is another type (no member that is a
value kept; an old `void` or `undefined` return may become a value).
A new export passes, as does a new optional argument after the last one, a
new member of a return union (a variant), and a new optional field on an
object type an argument takes. An argument's type is its
`unchecked_param_type` or `unchecked_optional_param_type`, else the type
wasm-bindgen writes for its Rust type; an `Option` argument is optional only
when every argument after it is, as wasm-bindgen marks it. A
`#[wasm_bindgen]` key, Rust type or item this script has no rule for is an
error. An object type inside a signature, and each written-out interface, is
compared field by field: a field removed fails; on input (an interface a
parameter type names) a new required field or an optional one made required
fails; on output (one a return type names, or a returned interface's field
does) a required field made optional fails; one both or neither name gets
both. `RENAMES` fails on a key removed or given another value, and on a new
key for a definition the tag already declared, since each renames a type
the package exported.

Tested by `tools/test_check_release_api.py`.
"""

from __future__ import annotations

import argparse
import ast
import json
import re
import subprocess
import sys
import tomllib
from collections.abc import Iterable
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
SCHEMA = "crates/fieldglass/schema/api.schema.json"
API_RULES = "crates/fieldglass/tests/api_rules.rs"
PACKAGE = "extension/package.json"

FEATURE_ROOTS = "x-fieldglass-feature-roots"
ALWAYS = "always"
TYPED_ARRAY = "x-fieldglass-typed-array"
ADDED_IN = "x-fieldglass-added-in"

# Keywords that say nothing about which values a schema accepts.
IGNORED = {"description", "title", "default", "examples", ADDED_IN, "$schema"}

# The array, number and object keywords this script reads. A `null`
# alternative drops them (#1910): `type: ["integer", "null"]` with `format`
# shares the keyword between both types, and JSON Schema applies none of these
# to `null`, so it means what `anyOf: [{type: integer, format}, {type: null}]`
# means. Any other keyword stays on a `null` alternative and is compared.
NOT_FOR_NULL = {
    "items", "minItems", "maxItems", TYPED_ARRAY,
    "format", "minimum", "maximum",
    "properties", "required", "additionalProperties",
}

SENT_LIST = re.compile(r"const SENT: &\[&str\] = &\[(?P<body>.*?)\];", re.DOTALL)

WASM_SRC = "crates/fieldglass-wasm/src"
# A wasm-bindgen attribute that gives a parameter or a return its TypeScript
# type, with the Rust string literal's body. wasm-bindgen 0.2.129's attribute
# list (wasm-bindgen-macro-support's parser.rs) has five that name or write
# TypeScript types: these three; `typescript_custom_section`, raw text the
# crate uses for the generated declarations and the HAND_WRITTEN interfaces;
# and `typescript_type`, which this crate does not use and `wasm_types`
# refuses, as it has no rule here.
WASM_TYPE_ATTR = re.compile(r'unchecked_(param|optional_param|return)_type\s*=\s*"((?:[^"\\]|\\.)*)"')
WASM_UNREAD_ATTR = re.compile(r"\btypescript_type\s*=")

# Names a host's TypeScript types use that are not schema definitions.
TS_BUILTINS = {
    "any", "unknown", "void", "null", "undefined", "never", "object",
    "string", "number", "boolean", "bigint", "true", "false",
    "Array", "Map", "Record", "Promise", "Partial", "Readonly",
    "Uint8Array", "Uint16Array", "Uint32Array", "Int8Array", "Int16Array", "Int32Array",
    "Float32Array", "Float64Array",
}
# The browser host's own TypeScript interfaces, written in a
# `typescript_custom_section` rather than generated from the schema, so they
# have no definition to classify. Each must still be declared there (checked
# on the working tree), so an entry cannot outlive its interface.
HAND_WRITTEN = {
    # `render`'s return: the schema's `Raster` with `rgba` as a Uint8Array
    # (lib.rs, #1156). Its `range` is the schema's `ColorRange`, which is
    # returned with it (`close_over_hand_written`), so the output rules cover it.
    "RenderedRaster": "lib.rs",
    # One stored object's fetched byte ranges, an argument of the Zarr
    # window call (zarr.rs). Plain numbers and bytes, no schema type inside.
    "ObjectRanges": "zarr.rs",
    # The last argument of every `*Async` method (#1085), `{ signal? }`
    # (async_calls.rs). An input type, with no schema type inside.
    "AsyncOptions": "async_calls.rs",
}
# The browser host's own classes, which wasm-bindgen generates from an
# exported Rust struct rather than from the schema. An `*Async` twin that
# resolves to one names it in its `unchecked_return_type` (#1085), as
# `Promise<FieldHandle>`. A class has no schema definition to classify; its
# methods are held by tools/check_js_api.py, which also fails a rename.
WASM_CLASSES = {"FieldHandle", "DisplayFieldHandle"}

# The setting the Public API job reads for the next release's bump.
RELEASE_TYPE = "tools/semver-release-type"
WORKSPACE_MANIFEST = "Cargo.toml"

# What each integer and number `format` admits: (lowest, highest, precision).
# Precision ranks an integer below `float` below `double`, so a field that
# went from `double` to `float` reads as narrowed. A format not listed here
# is an error rather than a guess.
FORMATS: dict[str, tuple[float, float, int]] = {
    "int8": (-(2**7), 2**7 - 1, 0),
    "int16": (-(2**15), 2**15 - 1, 0),
    "int32": (-(2**31), 2**31 - 1, 0),
    "int64": (-(2**63), 2**63 - 1, 0),
    "int": (-(2**63), 2**63 - 1, 0),
    "uint8": (0, 2**8 - 1, 0),
    "uint16": (0, 2**16 - 1, 0),
    "uint32": (0, 2**32 - 1, 0),
    "uint64": (0, 2**64 - 1, 0),
    "uint": (0, 2**64 - 1, 0),
    "float": (-3.4028234663852886e38, 3.4028234663852886e38, 1),
    "double": (float("-inf"), float("inf"), 2),
}

# The keywords a number or integer schema may carry here. Any other
# (`exclusiveMinimum`, `multipleOf`) is an error rather than unchecked.
NUMBER_KEYWORDS = {"type", "format", "minimum", "maximum"}

# The `contributes` keys this script has a rule for.
CONTRIBUTES_RULES = {
    "languages",
    "customEditors",
    "commands",
    "configuration",
    "menus",
    "keybindings",
    "colors",
    "walkthroughs",
}
# The fields of a custom editor and of a language this script has a rule for.
# Each is compared below, or says nothing about which files match.
EDITOR_FIELDS = {"viewType", "displayName", "selector", "priority"}
# A language's `configuration`, `icon` and `mimetypes` name its editing
# rules, icon and MIME types and match no file (`_mergeLanguage`,
# src/vs/editor/common/services/languagesRegistry.ts).
LANGUAGE_FIELDS = {
    "id",
    "aliases",
    "extensions",
    "filenames",
    "filenamePatterns",
    "configuration",
    "icon",
    "mimetypes",
}
# The fields of a color, a walkthrough and a walkthrough step this script has
# a rule for (#2617): the id, compared below, and fields that say nothing
# about which ids exist, so they may change (the schemas in
# src/vs/workbench/services/themes/common/colorExtensionPoint.ts and
# src/vs/workbench/contrib/welcomeGettingStarted/browser/gettingStartedExtensionPoint.ts).
# A `when` is left out on purpose: it hides a walkthrough or step, and needs
# a rule before one ships.
COLOR_FIELDS = {"id", "description", "defaults"}
WALKTHROUGH_FIELDS = {"id", "title", "icon", "description", "featuredFor", "steps"}
STEP_FIELDS = {"id", "title", "description", "button", "media", "completionEvents", "doneOn"}
# The language fields that say which files it matches, and what one entry is called.
MATCHED_LISTS = {"extensions": "extension", "filenames": "filename", "filenamePatterns": "filenamePattern"}
# A custom editor's priority, ranked as VS Code's `priorityToRank` ranks it
# (src/vs/workbench/services/editor/common/editorResolverService.ts). VS Code
# reads `builtin` from an extension that is not built in as `default`
# (`getSinglePriorityFromContribution` in contributedCustomEditors.ts).
PRIORITY_RANK = {"default": 2, "builtin": 2, "option": 1, "explicit": 0}
# The prefix of the command ids this extension owns. A menu or keybinding may
# also name a built-in command, which is not this extension's to keep.
OWN_COMMAND_PREFIX = "fieldglass."


class CheckError(Exception):
    """A file this script cannot read the way it expects; the message says why."""


# ---------------------------------------------------------------- schema


def parse_sent(text: str, where: str) -> list[str]:
    """The names in `api_rules.rs`'s `SENT` list."""
    m = SENT_LIST.search(text)
    if not m:
        raise CheckError(f"{where}: no `const SENT: &[&str] = &[...]` list found")
    names = re.findall(r'"([A-Za-z0-9_]+)"', m.group("body"))
    if not names:
        raise CheckError(f"{where}: the SENT list is empty")
    return names


def definitions(schema: dict, where: str) -> dict[str, dict]:
    defs = schema.get("$defs")
    if not isinstance(defs, dict) or not defs:
        raise CheckError(f"{where}: no `$defs` table")
    return defs


def ref_name(ref: str, where: str) -> str:
    prefix = "#/$defs/"
    if not ref.startswith(prefix):
        raise CheckError(f"{where}: `$ref` {ref!r} does not point into `$defs`")
    return ref[len(prefix):]


def refs_in(value: object, where: str) -> set[str]:
    out: set[str] = set()
    if isinstance(value, dict):
        if isinstance(value.get("$ref"), str):
            out.add(ref_name(value["$ref"], where))
        for v in value.values():
            out |= refs_in(v, where)
    elif isinstance(value, list):
        for v in value:
            out |= refs_in(v, where)
    return out


def reach(defs: dict[str, dict], roots: Iterable[str], where: str) -> set[str]:
    seen: set[str] = set()
    stack = [r for r in roots if r in defs]
    while stack:
        name = stack.pop()
        if name in seen:
            continue
        seen.add(name)
        stack.extend(refs_in(defs[name], f"{where} {name}") - seen)
    return seen


def feature_roots(schema: dict, where: str) -> dict[str, list[str]]:
    roots = schema.get(FEATURE_ROOTS)
    if not isinstance(roots, dict) or not all(isinstance(v, list) for v in roots.values()):
        raise CheckError(f"{where}: no `{FEATURE_ROOTS}` map of lists")
    return roots


def rust_string(body: str) -> str:
    """The text of a Rust `"..."` literal's body: `\\"` and `\\\\` unescaped."""
    return re.sub(r"\\(.)", r"\1", body)


def ts_type_names(expr: str) -> set[str]:
    """The type names a TypeScript type expression uses.

    String literal types (`"f32"`) and object literal keys (`values:`) are
    not type names, and the builtins in `TS_BUILTINS` are left out.
    """
    expr = re.sub(r'"(?:[^"\\]|\\.)*"', " ", expr)
    expr = re.sub(r"\b[A-Za-z_$][A-Za-z0-9_$]*\s*\??\s*:", " ", expr)
    return set(re.findall(r"\b[A-Za-z_$][A-Za-z0-9_$]*\b", expr)) - TS_BUILTINS


def wasm_types(sources: Iterable[str]) -> tuple[set[str], set[str]]:
    """(parameter type names, return type names) the browser host declares.

    Read from every `unchecked_param_type`, `unchecked_optional_param_type`
    and `unchecked_return_type` in the wasm crate's sources: what
    `@fieldglass/wasm` takes and gives back. An optional parameter is a
    parameter. A `typescript_type` attribute is an error: it names a type this
    script has no rule for.
    """
    params: set[str] = set()
    returns: set[str] = set()
    for text in sources:
        if WASM_UNREAD_ATTR.search(text):
            raise CheckError(
                "the wasm crate uses `typescript_type`, which tools/check_release_api.py has no rule for"
            )
        for kind, body in WASM_TYPE_ATTR.findall(text):
            names = ts_type_names(rust_string(body))
            (returns if kind == "return" else params).update(names)
    return params, returns


# The wasm crate's `throw`, which turns the API's error into the JavaScript
# value every failed call throws: its argument's type is what a caller catches.
THROW_FN = re.compile(r"\bfn\s+throw\s*\(\s*\w+\s*:\s*fieldglass::(\w+)\s*\)")


def thrown_types(sources: Iterable[str]) -> set[str]:
    """The schema type names the browser host throws, read off its `throw`."""
    return {name for text in sources for name in THROW_FN.findall(text)}


def close_over_hand_written(names: set[str], hand: dict[str, str], known: set[str]) -> set[str]:
    """`names` with every name a `HAND_WRITTEN`-style interface among them uses.

    An interface the crate writes out has no definition to `$ref` from, so
    the types its fields name are reached here: `RenderedRaster` is
    returned, and so is the `ColorRange` it holds. Only names in `known`
    (definitions and written-out interfaces) are added; a browser type such
    as `AbortSignal` is not a schema type to classify.
    """
    out = set(names)
    stack = [n for n in out if n in hand]
    while stack:
        for used in ts_type_names(hand[stack.pop()]) & known:
            if used not in out:
                out.add(used)
                if used in hand:
                    stack.append(used)
    return out


class HostRoots:
    """Where a schema type crosses a host boundary, read off the source.

    `sent`: the `SENT` list of `api_rules.rs`, the types read with the
    deserialize contract. `params` and `returns`: the type names the browser
    host's `unchecked_param_type` and `unchecked_return_type` attributes use.
    A name in `params` is input whether or not it is in `sent`: `WindowRequest`
    is not, and `MessageInfo` and `PlanItem` are returned and passed back.
    `thrown`: the type the host throws (`thrown_types`), which a caller is
    given as returns are.
    """

    def __init__(self, sent: Iterable[str], params: Iterable[str] = (), returns: Iterable[str] = (),
                 thrown: Iterable[str] = ()) -> None:
        self.sent = set(sent)
        self.params = set(params)
        self.returns = set(returns)
        self.thrown = set(thrown)

    def __or__(self, other: HostRoots) -> HostRoots:
        return HostRoots(self.sent | other.sent, self.params | other.params, self.returns | other.returns,
                         self.thrown | other.thrown)


def directions(schema: dict, roots: HostRoots, where: str) -> tuple[set[str], set[str]]:
    """(input names, output names) in one schema. A name in neither is in both.

    Input is what `SENT` or a browser parameter type reaches. Output is what a
    caller can get back (#1910): what a browser return type or the thrown
    type reaches, or a feature root that is neither in `SENT` nor a browser
    parameter type. A feature root only a parameter names is input alone.
    """
    defs = definitions(schema, where)
    missing = sorted(roots.sent - set(defs))
    if missing:
        raise CheckError(f"{where}: SENT names {missing}, which are not definitions")
    unknown = sorted((roots.params | roots.returns) - set(defs) - set(HAND_WRITTEN) - WASM_CLASSES)
    if unknown:
        raise CheckError(
            f"{where}: the wasm crate's unchecked_param_type/unchecked_return_type, or an interface they name, "
            f"use {unknown}, "
            "which are not schema definitions, TypeScript builtins, HAND_WRITTEN types or WASM_CLASSES"
        )
    thrown = sorted(roots.thrown - set(defs))
    if thrown:
        raise CheckError(f"{where}: the wasm crate throws {thrown}, which are not definitions")
    features = {r for names in feature_roots(schema, where).values() for r in names}
    inputs = reach(defs, roots.sent | roots.params, where)
    outputs = reach(defs, (features - roots.sent - roots.params) | roots.returns | roots.thrown, where)
    unreached = set(defs) - inputs - outputs
    return inputs | unreached, outputs | unreached


class Direction:
    """Which rules apply to a type: what a host sends, receives, or both."""

    def __init__(self, input: bool, output: bool) -> None:
        self.input = input
        self.output = output


def branches(schema: object, where: str) -> list[dict]:
    """The schema as a list of alternatives, each one type, `$ref` or value.

    `anyOf` and `oneOf` are flattened, a list-valued `type` is split per type,
    and an `enum` or `const` becomes one branch per value, so a value the old
    schema admitted can be looked for among the new one's alternatives.
    """
    if schema is True or schema == {}:
        return [{"any": True}]
    if schema is False:
        return []
    if not isinstance(schema, dict):
        raise CheckError(f"{where}: a schema that is not an object: {schema!r}")
    rest = {k: v for k, v in schema.items() if k not in IGNORED}
    if "nullable" in rest:
        # OpenAPI 3.0's form. schemars' draft 2020-12 settings write `null`
        # as a `type` list entry or an `anyOf` branch, which `admits_null`
        # reads; `nullable` would be read as neither.
        raise CheckError(f"{where}: `nullable` has no rule here; the schema writes `null` as a type")
    for key in ("anyOf", "oneOf"):
        if key in rest:
            members = rest.pop(key)
            if not isinstance(members, list):
                raise CheckError(f"{where}: `{key}` is not a list")
            out: list[dict] = []
            for i, member in enumerate(members):
                merged = dict(rest)
                if isinstance(member, dict):
                    merged.update(member)
                else:
                    merged = member
                out.extend(branches(merged, f"{where}|{i}"))
            return out
    if "$ref" in rest:
        return [{"$ref": ref_name(rest["$ref"], where)}]
    if "const" in rest or "enum" in rest:
        values = [rest.pop("const")] if "const" in rest else rest.pop("enum")
        if not isinstance(values, list):
            raise CheckError(f"{where}: `enum` is not a list")
        return [{"value": json.dumps(v, sort_keys=True), **rest} for v in values]
    kind = rest.get("type")
    if isinstance(kind, list):
        return [b for t in kind for b in branches({**rest, "type": t}, where)]
    if kind is None:
        if rest:
            raise CheckError(f"{where}: a schema with no type this script reads: {sorted(rest)}")
        return [{"any": True}]
    if kind == "null":
        return [{k: v for k, v in rest.items() if k not in NOT_FOR_NULL}]
    return [rest]


def value_type(encoded: str) -> str:
    value = json.loads(encoded)
    if value is None:
        return "null"
    if isinstance(value, bool):
        return "boolean"
    if isinstance(value, int):
        return "integer"
    if isinstance(value, float):
        return "number"
    if isinstance(value, str):
        return "string"
    if isinstance(value, list):
        return "array"
    return "object"


def numeric_range(branch: dict, where: str) -> tuple[float, float, int]:
    unknown = sorted(set(branch) - NUMBER_KEYWORDS)
    if unknown:
        raise CheckError(f"{where}: number keywords this script has no rule for: {unknown}")
    fmt = branch.get("format")
    if fmt is None:
        lo, hi, precision = float("-inf"), float("inf"), 2
    elif fmt in FORMATS:
        lo, hi, precision = FORMATS[fmt]
    else:
        raise CheckError(f"{where}: number format {fmt!r} has no range in FORMATS")
    if branch.get("type") == "integer":
        precision = 0
    if isinstance(branch.get("minimum"), (int, float)):
        lo = max(lo, branch["minimum"])
    if isinstance(branch.get("maximum"), (int, float)):
        hi = min(hi, branch["maximum"])
    return lo, hi, precision


def admits_value(branch: dict, encoded: str) -> bool:
    """Whether a new-side branch accepts one value the old side named."""
    if "any" in branch:
        return True
    if "value" in branch:
        return branch["value"] == encoded
    if "$ref" in branch:
        return False
    kind = value_type(encoded)
    expected = branch.get("type")
    if expected == kind or (expected == "number" and kind == "integer"):
        if kind in ("integer", "number"):
            lo, hi, precision = numeric_range(branch, "value")
            value = json.loads(encoded)
            return lo <= value <= hi and (precision > 0 or float(value).is_integer())
        return True
    return False


def compare(old: object, new: object, direction: Direction, where: str) -> list[str]:
    """Every way `new` accepts less than `old`, with where it was found."""
    new_branches = branches(new, where)
    old_branches = branches(old, where)
    problems: list[str] = []
    if direction.output and admits_null(new_branches) and not admits_null(old_branches):
        problems.append(f"{where}: newly accepts `null` on an output type")
    for ob in old_branches:
        # One of several old alternatives of its type: a union's variant.
        union = sum(1 for b in old_branches if "value" not in b and b.get("type", 0) == ob.get("type", 1)) > 1
        problems.extend(covered(ob, new_branches, direction, where, union))
    return problems


def admits_null(alternatives: list[dict]) -> bool:
    """Whether one of a schema's alternatives accepts `null`.

    A `$ref` does not count: the definition it names is compared on its own,
    under the directions that reach it, so a `null` added there is reported
    there.
    """
    return any("any" in b or b.get("type") == "null" or b.get("value") == "null" for b in alternatives)


def describe(branch: dict) -> str:
    if "value" in branch:
        return f"the value {branch['value']}"
    if "$ref" in branch:
        return f"`{branch['$ref']}`"
    if "any" in branch:
        return "any value"
    return f"`{branch.get('type')}`"


def covered(ob: dict, new_branches: list[dict], direction: Direction, where: str, union: bool = False) -> list[str]:
    """Problems with the new alternative that best covers one old one.

    `union` says the old branch was one variant of several of its type, so
    when no new alternative covers it the report says a variant went.
    """
    if any("any" in nb for nb in new_branches):
        return []
    if "any" in ob:
        return [f"{where}: narrowed, no longer accepts any value"]
    if "value" in ob:
        if any(admits_value(nb, ob["value"]) for nb in new_branches):
            return []
        return [f"{where}: narrowed, no longer accepts {describe(ob)} (a removed enum value or variant)"]
    if "$ref" in ob:
        if any(nb.get("$ref") == ob["$ref"] for nb in new_branches):
            return []
        return [f"{where}: narrowed, no longer refers to {describe(ob)}"]
    candidates = [nb for nb in new_branches if same_kind(ob, nb)]
    if not candidates:
        return [f"{where}: narrowed, no longer accepts {describe(ob)}"]
    best: list[str] | None = None
    for nb in candidates:
        found = compare_typed(ob, nb, direction, where)
        if not found:
            return []
        if best is None or len(found) < len(best):
            best = found
    if union and best:
        # A removed or changed variant of a union: no new alternative matches,
        # and the nearest one's differences say which.
        return [f"{where}: narrowed, no variant accepts a former `{ob['type']}` one; the closest differs: " + "; ".join(best)]
    return best or []


def same_kind(ob: dict, nb: dict) -> bool:
    if "type" not in nb or "value" in nb:
        return False
    return nb["type"] == ob["type"] or (ob["type"] == "integer" and nb["type"] == "number")


def compare_typed(ob: dict, nb: dict, direction: Direction, where: str) -> list[str]:
    kind = ob["type"]
    if kind in ("integer", "number"):
        olo, ohi, oprec = numeric_range(ob, where)
        nlo, nhi, nprec = numeric_range(nb, where)
        problems = []
        if nlo > olo or nhi < ohi:
            problems.append(f"{where}: narrowed, range [{olo}, {ohi}] is now [{nlo}, {nhi}]")
        if nprec < oprec:
            problems.append(
                f"{where}: narrowed, `{ob.get('format', ob['type'])}` is now `{nb.get('format', nb['type'])}`"
            )
        return problems
    if kind == "array":
        return compare_array(ob, nb, direction, where)
    if kind == "object":
        return compare_object(ob, nb, direction, where)
    if kind in ("string", "boolean", "null"):
        leftover = sorted(k for k in set(ob) | set(nb) if k != "type" and ob.get(k) != nb.get(k))
        if leftover:
            return [f"{where}: `{kind}` keywords changed: {leftover}"]
        return []
    raise CheckError(f"{where}: type {kind!r} has no rule here")


def compare_array(ob: dict, nb: dict, direction: Direction, where: str) -> list[str]:
    problems = []
    if "items" in ob or "items" in nb:
        problems += compare(ob.get("items", True), nb.get("items", True), direction, f"{where}[]")
    if nb.get("minItems", 0) > ob.get("minItems", 0):
        problems.append(f"{where}: narrowed, minItems {ob.get('minItems', 0)} is now {nb['minItems']}")
    if direction.output and ob.get("minItems", 0) >= 1 and nb.get("minItems", 0) < 1:
        # #1871: a returned value may not become possibly empty. A lower
        # `minItems` that stays 1 or more is a widening, which passes on an
        # output type as a raised `maxItems` does.
        problems.append(
            f"{where}: may now be empty on an output type, minItems {ob['minItems']} is now {nb.get('minItems', 0)}"
        )
    omax, nmax = ob.get("maxItems"), nb.get("maxItems")
    if nmax is not None and (omax is None or nmax < omax):
        problems.append(f"{where}: narrowed, maxItems {omax} is now {nmax}")
    if TYPED_ARRAY in ob and ob[TYPED_ARRAY] != nb.get(TYPED_ARRAY):
        problems.append(f"{where}: narrowed, no longer accepts a {ob[TYPED_ARRAY]}")
    unknown = sorted(set(ob) - {"type", "items", "minItems", "maxItems", TYPED_ARRAY})
    if unknown:
        raise CheckError(f"{where}: array keywords this script has no rule for: {unknown}")
    return problems


def compare_object(ob: dict, nb: dict, direction: Direction, where: str) -> list[str]:
    unknown = sorted((set(ob) | set(nb)) - {"type", "properties", "required", "additionalProperties"})
    if unknown:
        raise CheckError(f"{where}: object keywords this script has no rule for: {unknown}")
    problems = []
    old_props = ob.get("properties", {})
    new_props = nb.get("properties", {})
    old_req = set(ob.get("required", []))
    new_req = set(nb.get("required", []))
    for key, sub in old_props.items():
        if key not in new_props:
            problems.append(f"{where}.{key}: property removed")
            continue
        problems += compare(sub, new_props[key], direction, f"{where}.{key}")
    if direction.input:
        for key in sorted(new_req - old_req):
            problems.append(f"{where}.{key}: newly required on an input type")
    if direction.output:
        for key in sorted((old_req - new_req) & set(new_props)):
            problems.append(f"{where}.{key}: no longer required on an output type")
    old_extra = ob.get("additionalProperties", True)
    new_extra = nb.get("additionalProperties", True)
    if old_extra is not False:
        if new_extra is False:
            problems.append(f"{where}: narrowed, `additionalProperties` is now false")
        else:
            problems += compare(old_extra, new_extra, direction, f"{where}{{*}}")
    return problems


def check_schema(old: dict, new: dict, old_roots: HostRoots, new_roots: HostRoots) -> list[str]:
    """Every way the new schema breaks the old one's npm contract.

    Each side's roots classify that side's schema, and a type takes every
    direction either side gives it, so the working tree cannot drop a rule
    the baseline applied.
    """
    old_defs = definitions(old, "baseline schema")
    new_defs = definitions(new, "schema")
    old_in, old_out = directions(old, old_roots, "baseline schema")
    new_in, new_out = directions(new, new_roots, "schema")
    inputs, outputs = old_in | new_in, old_out | new_out
    problems = []
    for name, old_def in sorted(old_defs.items()):
        if name not in new_defs:
            problems.append(f"{name}: definition removed")
            continue
        direction = Direction(name in inputs, name in outputs)
        problems += compare(old_def, new_defs[name], direction, name)
    old_features = feature_roots(old, "baseline schema")
    new_features = feature_roots(new, "schema")
    for feature, names in sorted(old_features.items()):
        kept = set(new_features.get(feature, [])) | set(new_features.get(ALWAYS, []))
        for name in names:
            if name not in kept:
                problems.append(f"{name}: no longer a root of the `{feature}` build ({FEATURE_ROOTS})")
    return problems


def direction_table(old: dict, new: dict, old_roots: HostRoots, new_roots: HostRoots) -> str:
    old_in, old_out = directions(old, old_roots, "baseline schema")
    new_in, new_out = directions(new, new_roots, "schema")
    names = set(definitions(new, "schema"))
    inputs, outputs = (old_in | new_in) & names, (old_out | new_out) & names
    both = inputs & outputs
    return (
        f"input types ({len(inputs - both)}): {', '.join(sorted(inputs - both))}\n"
        f"types with both rules ({len(both)}): {', '.join(sorted(both))}\n"
        f"output types: {len(outputs - both)}"
    )


# ------------------------------------------------------------ contributes


def as_list(value: object, where: str) -> list:
    if value is None:
        return []
    if isinstance(value, dict):
        return [value]
    if isinstance(value, list):
        return value
    raise CheckError(f"{where}: expected a list or an object, got {type(value).__name__}")


def ids(entries: Iterable[object], key: str, where: str) -> set[str]:
    out = set()
    for entry in entries:
        if not isinstance(entry, dict) or not isinstance(entry.get(key), str):
            raise CheckError(f"{where}: an entry without a string `{key}`: {entry!r}")
        out.add(entry[key])
    return out


def settings(contributes: dict, where: str) -> dict[str, dict]:
    out: dict[str, dict] = {}
    for section in as_list(contributes.get("configuration"), f"{where} configuration"):
        props = section.get("properties", {}) if isinstance(section, dict) else None
        if not isinstance(props, dict):
            raise CheckError(f"{where}: a configuration section without a `properties` object")
        out.update(props)
    return out


def public_commands(contributes: dict, where: str) -> set[str]:
    out = ids(as_list(contributes.get("commands"), f"{where} commands"), "command", f"{where} commands")
    menus = contributes.get("menus", {})
    if not isinstance(menus, dict):
        raise CheckError(f"{where}: `menus` is not an object")
    referenced = set()
    for menu, entries in menus.items():
        for entry in as_list(entries, f"{where} menus.{menu}"):
            if isinstance(entry, dict) and isinstance(entry.get("command"), str):
                referenced.add(entry["command"])
    for entry in as_list(contributes.get("keybindings"), f"{where} keybindings"):
        if isinstance(entry, dict) and isinstance(entry.get("command"), str):
            referenced.add(entry["command"].lstrip("-"))
    return out | {c for c in referenced if c.startswith(OWN_COMMAND_PREFIX)}


def setting_types(spec: dict) -> set[str]:
    kind = spec.get("type")
    if kind is None:
        return set()
    return set(kind) if isinstance(kind, list) else {kind}


def folded(entries: object, where: str) -> dict[str, str]:
    """A list of strings by their lowercased form, as VS Code compares them.

    A custom editor's `filenamePattern` is matched with `ignoreCase: true`
    (`globMatchesResource`, editorResolverService.ts), and a language's
    `extensions`, `filenames` and `filenamePatterns` against the lowercased
    path, case-insensitively (`getMimeTypes` and `getAssociationByPath`,
    src/vs/editor/common/services/languagesAssociations.ts). So `*.NC` and
    `*.nc` match the same files.
    """
    out = {}
    for entry in as_list(entries, where):
        if not isinstance(entry, str):
            raise CheckError(f"{where}: an entry that is not a string: {entry!r}")
        out.setdefault(entry.lower(), entry)
    return out


def patterns(entry: dict, where: str) -> dict[str, str]:
    """A custom editor's `selector` patterns, by their lowercased form.

    VS Code calls `selector.some(...)` (`CustomEditorInfo.matches`,
    customEditor.ts), so a `selector` that is not a list matches nothing and
    is an error here, where `as_list` would take an object as one entry.
    """
    selector = entry.get("selector")
    if selector is not None and not isinstance(selector, list):
        raise CheckError(f"{where}: `selector` is not a list: {selector!r}")
    items = as_list(selector, f"{where} selector")
    for item in items:
        if not isinstance(item, dict) or set(item) != {"filenamePattern"}:
            raise CheckError(f"{where}: a selector entry other than one `filenamePattern`: {item!r}")
    return folded([item["filenamePattern"] for item in items], f"{where} selector")


def priorities(entry: dict, where: str) -> tuple[str, str, str]:
    """(editor, diff editor, older editor) priority, as VS Code reads them.

    `getPriorityFromContribution` (contributedCustomEditors.ts): a string sets
    the editor's priority and leaves diffs on `explicit`; the object form sets
    each with `textEditor` and `diffEditor`; unset, the editor is `default`
    and diffs are `explicit`. A value VS Code has no meaning for is an error.

    Older VS Code (1.131 and before, so this extension's 1.85 floor) knows
    only `default`, `option` and `builtin`, and reads anything else as
    `default`, `explicit` and the object form included. The third value is
    that reading: `explicit` to `option` raises the priority on a current
    VS Code and lowers it on 1.85.
    """
    value = entry.get("priority")
    if value is None or isinstance(value, str):
        editor, diff = value or "default", "explicit"
    elif isinstance(value, dict) and set(value) <= {"textEditor", "diffEditor"}:
        editor, diff = value.get("textEditor", "default"), value.get("diffEditor", "explicit")
    else:
        raise CheckError(f"{where}: a `priority` this check cannot read: {value!r}")
    for one in (editor, diff):
        if one not in PRIORITY_RANK:
            raise CheckError(f"{where}: unknown priority {one!r}; VS Code's are {sorted(PRIORITY_RANK)}")
    return editor, diff, "option" if value == "option" else "default"


def by_key(entries: Iterable[object], key: str, where: str) -> dict[str, dict]:
    """The entries by their string `key` (`ids` has already refused the rest).

    VS Code keeps the first custom editor with a `viewType` and ignores the
    rest (`add`, contributedCustomEditors.ts), so a second one is an error.
    It merges the entries of a language `id` (`_registerLanguage`,
    languagesRegistry.ts), so their `extensions`, `filenames` and
    `filenamePatterns` are joined here.
    """
    out: dict[str, dict] = {}
    for entry in entries:
        if not isinstance(entry, dict) or not isinstance(entry.get(key), str):
            continue
        name = entry[key]
        if name not in out:
            out[name] = dict(entry)
        elif key == "viewType":
            raise CheckError(f"{where}: viewType {name!r} appears twice; VS Code ignores the second")
        else:
            merged = out[name]
            for field, value in entry.items():
                if field in MATCHED_LISTS:
                    merged[field] = as_list(merged.get(field), where) + as_list(value, where)
                else:
                    merged.setdefault(field, value)
    return out


def unruled(side: str, label: str, entries: dict[str, dict], fields: set[str]) -> list[str]:
    return [
        f"{side} {label} {name!r} has {sorted(set(entry) - fields)}, which this check has no rule for; "
        "add one to tools/check_release_api.py"
        for name, entry in sorted(entries.items())
        if set(entry) - fields
    ]


def check_matching(old: dict, new: dict) -> list[str]:
    """What a custom editor or a language kept at the tag stopped matching (#1916).

    A custom editor, by `viewType`: a `filenamePattern` removed, or its editor
    or diff-editor priority lowered (`default` to `option` or `explicit`,
    `option` to `explicit`, and anything to `option` that older VS Code
    read as `default`). A language, by `id`: an entry of `extensions`,
    `filenames` or `filenamePatterns` removed. One removed whole is reported
    once, as its id. A field neither rule covers fails on either side.
    """
    problems = []
    old_editors = by_key(as_list(old.get("customEditors"), "customEditors"), "viewType", "baseline customEditors")
    new_editors = by_key(as_list(new.get("customEditors"), "customEditors"), "viewType", "customEditors")
    old_languages = by_key(as_list(old.get("languages"), "languages"), "id", "baseline languages")
    new_languages = by_key(as_list(new.get("languages"), "languages"), "id", "languages")
    for side, editors, languages in (
        ("baseline", old_editors, old_languages),
        ("working tree", new_editors, new_languages),
    ):
        problems += unruled(side, "custom editor", editors, EDITOR_FIELDS)
        problems += unruled(side, "language", languages, LANGUAGE_FIELDS)
    for name, before in sorted(old_languages.items()):
        after = new_languages.get(name)
        if after is None:
            continue
        for field, label in MATCHED_LISTS.items():
            where = f"language {name!r} {field}"
            was, now = folded(before.get(field), f"baseline {where}"), folded(after.get(field), where)
            problems += [f"language {name!r}: {label} {was[e]!r} removed" for e in sorted(was.keys() - now.keys())]
    for name, before in sorted(old_editors.items()):
        after = new_editors.get(name)
        if after is None:
            continue
        where = f"custom editor {name!r}"
        was, now = patterns(before, f"baseline {where}"), patterns(after, where)
        problems += [f"{where}: filenamePattern {was[p]!r} removed" for p in sorted(was.keys() - now.keys())]
        was, now = priorities(before, f"baseline {where}"), priorities(after, where)
        for label, a, b in zip(("priority", "diffEditor priority"), was, now):
            if PRIORITY_RANK[b] < PRIORITY_RANK[a]:
                problems.append(f"{where}: {label} {a!r} is now {b!r}")
        if PRIORITY_RANK[now[2]] < PRIORITY_RANK[was[2]] and PRIORITY_RANK[now[0]] >= PRIORITY_RANK[was[0]]:
            problems.append(
                f"{where}: priority {before.get('priority')!r} is now 'option', "
                "which VS Code 1.85 reads as lowered from 'default'"
            )
    return problems


def listed(contributes: dict, key: str, where: str) -> list:
    """`colors` or `walkthroughs`, which VS Code reads only as a list.

    A single object registers nothing: the color extension point reports
    "'configuration.colors' must be a array" (colorExtensionPoint.ts), and
    the walkthrough service returns early unless `walkthroughs.length` is
    set (gettingStartedService.ts). So where `as_list` takes an object as one
    entry, as `commands` and `configuration` allow, this is an error.
    """
    value = contributes.get(key)
    if value is None:
        return []
    if not isinstance(value, list):
        raise CheckError(f"{where}: `{key}` is not a list, so VS Code registers none of it: {value!r}")
    return value


def walkthroughs(contributes: dict, where: str) -> dict[str, dict]:
    """The walkthroughs by `id`, refusing what VS Code cannot read the same way.

    VS Code files a walkthrough under `<extension id>#<id>`, logs "Skipping
    attempt to overwrite walkthrough" for a later one of the same id and
    keeps the first, and calls `steps.map(...)` (`_registerWalkthrough`,
    gettingStartedService.ts). So a second walkthrough with an id and a
    `steps` that is not a list are errors here.
    """
    out: dict[str, dict] = {}
    for entry in listed(contributes, "walkthroughs", where):
        if not isinstance(entry, dict) or not isinstance(entry.get("id"), str):
            raise CheckError(f"{where} walkthroughs: an entry without a string `id`: {entry!r}")
        if entry["id"] in out:
            raise CheckError(f"{where} walkthroughs: id {entry['id']!r} appears twice; VS Code keeps one")
        steps = entry.get("steps")
        if steps is not None and not isinstance(steps, list):
            raise CheckError(f"{where} walkthrough {entry['id']!r}: `steps` is not a list: {steps!r}")
        out[entry["id"]] = entry
    return out


def check_walkthroughs(old: dict, new: dict) -> list[str]:
    """Colors and walkthroughs (#2617): an id removed, or a field with no rule.

    A theme or `workbench.colorCustomizations` names a color by its id, and
    `workbench.action.openWalkthrough` opens a walkthrough, or one of its
    steps, by id. VS Code looks all of them up by exact string: a color in
    `colorsById` (colorUtils.ts), a walkthrough with `walkthrough.id ===`
    and a step as `<walkthrough>#<step>` (gettingStarted.contribution.ts).
    So the ids compare case-sensitively here. A changed default, title,
    description or media passes.
    """
    problems = []
    old_walkthroughs, new_walkthroughs = walkthroughs(old, "baseline"), walkthroughs(new, "working tree")
    for side, table, found in (("baseline", old, old_walkthroughs), ("working tree", new, new_walkthroughs)):
        colors = {}
        # `check_contributes` has already run `ids` over these, which refuses
        # an entry without a string `id`. `listed` refuses a single object,
        # which `as_list` there took as one entry.
        for entry in listed(table, "colors", side):
            colors.setdefault(entry["id"], {}).update(entry)
        problems += unruled(side, "color", colors, COLOR_FIELDS)
        problems += unruled(side, "walkthrough", found, WALKTHROUGH_FIELDS)
        for name, entry in sorted(found.items()):
            steps = {}
            for step in entry.get("steps") or []:
                if not isinstance(step, dict) or not isinstance(step.get("id"), str):
                    raise CheckError(f"{side} walkthrough {name!r}: a step without a string `id`: {step!r}")
                # `_registerWalkthrough` throws "Attempting to register step
                # with id ... twice", so no step after it registers.
                if step["id"] in steps:
                    raise CheckError(f"{side} walkthrough {name!r}: step id {step['id']!r} appears twice")
                steps[step["id"]] = step
            problems += unruled(side, f"walkthrough {name!r} step", steps, STEP_FIELDS)
    for name, before in sorted(old_walkthroughs.items()):
        after = new_walkthroughs.get(name)
        if after is None:
            continue
        was = {step["id"] for step in before.get("steps") or []}
        now = {step["id"] for step in after.get("steps") or []}
        problems += [f"walkthrough {name!r}: step id {step!r} removed" for step in sorted(was - now)]
    return problems


def check_contributes(old_pkg: dict, new_pkg: dict) -> list[str]:
    """Every public id in the old `contributes` that the new one dropped."""
    old = old_pkg.get("contributes", {})
    new = new_pkg.get("contributes", {})
    if not isinstance(old, dict) or not isinstance(new, dict):
        raise CheckError("`contributes` is not an object")
    problems = []
    for side, table in (("baseline", old), ("working tree", new)):
        unknown = sorted(set(table) - CONTRIBUTES_RULES)
        if unknown:
            problems.append(
                f"{side} `contributes` has {unknown}, which this check has no rule for; "
                "add one to tools/check_release_api.py"
            )
    pairs = (
        ("languages", "id", "language id"),
        ("customEditors", "viewType", "custom editor viewType"),
        ("colors", "id", "color id"),
        ("walkthroughs", "id", "walkthrough id"),
    )
    for key, field, label in pairs:
        before = ids(as_list(old.get(key), key), field, f"baseline {key}")
        after = ids(as_list(new.get(key), key), field, key)
        problems += [f"{label} {name!r} removed" for name in sorted(before - after)]
    problems += check_matching(old, new)
    problems += check_walkthroughs(old, new)
    before = public_commands(old, "baseline")
    after = public_commands(new, "working tree")
    problems += [f"command id {name!r} removed" for name in sorted(before - after)]
    old_settings = settings(old, "baseline")
    new_settings = settings(new, "working tree")
    for key, spec in sorted(old_settings.items()):
        if key not in new_settings:
            problems.append(f"setting {key!r} removed")
            continue
        now = new_settings[key]
        old_types, new_types = setting_types(spec), setting_types(now)
        # A setting with no `type` takes any value, so only a typed one narrows.
        if new_types:
            lost = (old_types or {"any"}) - new_types - ({"integer"} if "number" in new_types else set())
            if lost:
                problems.append(f"setting {key!r}: type {sorted(old_types) or 'any'} is now {sorted(new_types)}")
        if "enum" in now:
            allowed = {json.dumps(v, sort_keys=True) for v in now["enum"]}
            if "enum" not in spec:
                problems.append(f"setting {key!r}: narrowed to an enum")
            else:
                for value in spec["enum"]:
                    if json.dumps(value, sort_keys=True) not in allowed:
                        problems.append(f"setting {key!r}: enum value {value!r} removed")
    return problems


# ---------------------------------------------------------- wasm exports
#
# What `@fieldglass/wasm` exports, read off the wasm crate's source with no
# build (owner decision on #1914, 2026-11-21): every `#[wasm_bindgen]`
# function, class and method, with its arguments and return type as the
# package's `.d.ts` spells them. wasm-bindgen 0.2.130's rules, from
# wasm-bindgen-macro-support's parser.rs and wasm-bindgen-cli-support's
# js/binding.rs: a free function must be `pub`; a method is exported only
# when it is `pub` (`pub(crate)` is not); a `pub` field of an exported struct
# is exported too; an `Option<T>` argument is optional only when every
# argument after it is.

# The `#[wasm_bindgen(...)]` keys this script reads, by where they sit. Any
# other key on an export (`constructor`, `getter`, `skip`, `inspectable`, ...)
# is an error rather than unchecked, as an unknown schema keyword is.
EXPORT_KEYS = {
    "fn": {"js_name", "unchecked_return_type"},
    "method": {"js_name", "unchecked_return_type"},
    "impl": {"js_class", "wasm_bindgen_futures"},
    "struct": {"js_name"},
    "param": {"js_name", "unchecked_param_type", "unchecked_optional_param_type"},
    # A `const` that holds TypeScript text for the `.d.ts`.
    "item": {"typescript_custom_section"},
}

# How wasm-bindgen writes a Rust type that has no `unchecked_*_type` in the
# `.d.ts` (`adapter2ts`, wasm-bindgen-cli-support's js/binding.rs, read at
# 0.2.129 and 0.2.130). A slice or `Vec` of numbers is its typed array. From
# 0.2.130 an argument also takes a plain array of the element type
# (`Float64Array | number[]`, `bigint[]` for 64-bit elements,
# `plain_array_element_ty`), except a `&mut` slice, which is written back to;
# 0.2.129 wrote the typed array alone. Each side is read with the wasm-bindgen
# its `Cargo.lock` pins, as the package's build uses it. A type not listed, and
# not an exported struct, is an error.
RUST_NUMBERS = {"u8", "u16", "u32", "i8", "i16", "i32", "f32", "f64", "usize", "isize"}
RUST_BIGINTS = {"u64", "i64", "u128", "i128"}
RUST_SLICES = {
    "u8": "Uint8Array", "i8": "Int8Array", "u16": "Uint16Array", "i16": "Int16Array",
    "u32": "Uint32Array", "i32": "Int32Array", "f32": "Float32Array", "f64": "Float64Array",
    "u64": "BigUint64Array", "i64": "BigInt64Array",
}
RUST_BIGINT_ELEMENTS = {"u64", "i64"}
# The first wasm-bindgen that writes `| number[]` on a numeric slice argument.
PLAIN_ARRAY_ARGUMENTS = (0, 2, 130)
LOCKFILE = "Cargo.lock"


def bindgen_version(lockfile: str, where: str) -> tuple[int, ...]:
    """The wasm-bindgen version a `Cargo.lock` pins; one, or it is an error."""
    try:
        packages = tomllib.loads(lockfile).get("package", [])
    except tomllib.TOMLDecodeError as err:
        raise CheckError(f"{where}: not TOML: {err}") from err
    found = sorted({p.get("version") for p in packages if p.get("name") == "wasm-bindgen"})
    if len(found) != 1:
        raise CheckError(f"{where}: expected one wasm-bindgen version, found {found}")
    try:
        return tuple(int(part) for part in found[0].split("."))
    except ValueError as err:
        raise CheckError(f"{where}: wasm-bindgen version {found[0]!r} is not numeric") from err
RUST_JS_TYPES = {
    "JsValue": "any", "String": "string", "str": "string", "char": "string", "bool": "boolean",
    "Promise": "Promise<any>", "Object": "object", "Array": "any[]", "Function": "Function",
    "JsString": "string", **{name: name for name in RUST_SLICES.values()},
}

# TypeScript members that mean a value may be absent, and ones that accept anything.
TS_EMPTY = {"null", "undefined", "void"}
TS_ANY = {"any", "unknown"}

RUST_TOKEN = re.compile(
    r"""
    (?P<space>\s+)
  | (?P<line>//[^\n]*)
  | (?P<block>/\*)
  | (?P<raw>b?r(?P<hashes>\#*)")
  | (?P<str>b?"(?:[^"\\]|\\.)*")
  | (?P<char>b?'(?:[^'\\\n]|\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F]{1,6}\}|.))')
  | (?P<lifetime>'[A-Za-z_][A-Za-z0-9_]*)
  | (?P<ident>r\#[A-Za-z_][A-Za-z0-9_]*|[A-Za-z_][A-Za-z0-9_]*)
  | (?P<num>[0-9][0-9A-Za-z_.]*)
  | (?P<punct>::|->|=>|[^\sA-Za-z0-9_])
    """,
    re.VERBOSE | re.DOTALL,
)

# A token: (kind, text, line). `str` tokens carry the literal's text.
Token = tuple[str, str, int]


def rust_tokens(text: str, where: str) -> list[Token]:
    """The source's tokens, comments dropped and string literals decoded."""
    out: list[Token] = []
    pos, line = 0, 1
    while pos < len(text):
        m = RUST_TOKEN.match(text, pos)
        if not m:
            raise CheckError(f"{where}:{line}: cannot read the Rust source here")
        kind = m.lastgroup if m.lastgroup != "hashes" else "raw"
        if m.group("raw") is not None:
            kind = "raw"
        end = m.end()
        if kind == "block":
            depth, end = 1, m.end()
            while depth:
                nxt = re.compile(r"/\*|\*/").search(text, end)
                if not nxt:
                    raise CheckError(f"{where}:{line}: an unterminated block comment")
                depth += 1 if nxt.group() == "/*" else -1
                end = nxt.end()
        elif kind == "raw":
            close = '"' + m.group("hashes")
            stop = text.find(close, end)
            if stop < 0:
                raise CheckError(f"{where}:{line}: an unterminated raw string")
            out.append(("str", text[end:stop], line))
            end = stop + len(close)
        elif kind == "str":
            body = m.group()[m.group().index('"') + 1 : -1]
            out.append(("str", rust_string(body), line))
        elif kind not in ("space", "line"):
            out.append((kind, m.group(), line))
        line += text.count("\n", pos, end)
        pos = end
    return out


OPEN = {"(": ")", "[": "]", "{": "}"}


def group_end(tokens: list[Token], i: int, where: str) -> int:
    """The index just past the bracket group that opens at `tokens[i]`."""
    stack = []
    for j in range(i, len(tokens)):
        kind, text, _ = tokens[j]
        if kind != "punct":
            continue
        if text in OPEN:
            stack.append(OPEN[text])
        elif text in OPEN.values():
            if not stack or stack.pop() != text:
                raise CheckError(f"{where}:{tokens[j][2]}: unbalanced `{text}`")
            if not stack:
                return j + 1
    raise CheckError(f"{where}:{tokens[i][2]}: unclosed `{tokens[i][1]}`")


def split_top(tokens: list[Token], sep: str, angles: bool = False) -> list[list[Token]]:
    """`tokens` split at each `sep` outside brackets (and `<...>` when `angles`)."""
    parts: list[list[Token]] = [[]]
    depth = 0
    for tok in tokens:
        kind, text, _ = tok
        if kind == "punct":
            if text in OPEN or (angles and text == "<"):
                depth += 1
            elif text in OPEN.values() or (angles and text == ">"):
                depth -= 1
            elif text == sep and depth == 0:
                parts.append([])
                continue
        parts[-1].append(tok)
    return [p for p in parts if p]


def type_text(tokens: list[Token]) -> str:
    """A Rust type written back as one string, without spaces (`&mut` aside)."""
    out = ""
    for kind, text, _ in tokens:
        if kind in ("ident", "lifetime") and out and (out[-1].isalnum() or out[-1] == "_"):
            out += " "
        out += json.dumps(text) if kind == "str" else text
    return out


class Attr:
    """One outer attribute: its path, and its `(...)` tokens if any."""

    def __init__(self, path: str, args: list[Token] | None, line: int) -> None:
        self.path = path
        self.args = args
        self.line = line


def read_attrs(tokens: list[Token], i: int, where: str) -> tuple[list[Attr], int]:
    attrs = []
    while i < len(tokens) and tokens[i][1] == "#":
        if i + 1 < len(tokens) and tokens[i + 1][1] == "!":
            i = group_end(tokens, i + 2, where)
            continue
        end = group_end(tokens, i + 1, where)
        inner = tokens[i + 2 : end - 1]
        path_end = 0
        while path_end < len(inner) and (inner[path_end][0] == "ident" or inner[path_end][1] == "::"):
            path_end += 1
        path = "".join(t[1] for t in inner[:path_end])
        rest = inner[path_end:]
        args = rest[1:-1] if rest and rest[0][1] == "(" else None
        attrs.append(Attr(path, args, tokens[i][2]))
        i = end
    return attrs, i


def bindgen(attrs: list[Attr], position: str, where: str) -> dict[str, str] | None:
    """The `#[wasm_bindgen(...)]` keys on an item, or None if it has none.

    A key with no rule for `position` is an error, and so is a
    `cfg_attr` that would add one, which this script cannot evaluate.
    """
    found: dict[str, str] | None = None
    for attr in attrs:
        if attr.path == "cfg_attr" and any(t[1] == "wasm_bindgen" for t in attr.args or []):
            raise CheckError(f"{where}:{attr.line}: a `cfg_attr` with `wasm_bindgen` has no rule here")
        if attr.path not in ("wasm_bindgen", "wasm_bindgen::prelude::wasm_bindgen"):
            continue
        found = found if found is not None else {}
        for entry in split_top(attr.args or [], ","):
            key = entry[0][1]
            value = entry[2:] if len(entry) > 1 and entry[1][1] == "=" else []
            if key not in EXPORT_KEYS[position]:
                raise CheckError(
                    f"{where}:{attr.line}: `#[wasm_bindgen({key})]` on {position_label(position)} has no rule in "
                    "tools/check_release_api.py; add one"
                )
            found[key] = value[0][1] if len(value) == 1 else type_text(value)
    return found


def position_label(position: str) -> str:
    return {"fn": "a function", "method": "a method", "impl": "an impl block", "struct": "a struct",
            "param": "an argument", "item": "this item"}[position]


def cfgs(attrs: list[Attr]) -> list[str]:
    return [type_text(a.args or []) for a in attrs if a.path == "cfg"]


class Param:
    """One argument as the `.d.ts` declares it: optional or not, and its type."""

    def __init__(self, name: str, optional: bool, ts: str) -> None:
        self.name = name
        self.optional = optional
        self.ts = ts


class Export:
    """A function, class or method of the package, keyed by its JavaScript name."""

    def __init__(self, kind: str, where: str, cfg: Iterable[str], params: list[Param] | None = None,
                 returns: str = "", static: bool = False) -> None:
        self.kind = kind
        self.where = where
        self.cfg = frozenset(cfg)
        self.params = params or []
        self.returns = returns
        self.static = static


class Crate:
    """The wasm crate's exports, read from its `lib.rs` and the modules it declares."""

    def __init__(self, sources: dict[str, str], bindgen: tuple[int, ...] = PLAIN_ARRAY_ARGUMENTS) -> None:
        self.sources = sources
        self.plain_arrays = bindgen >= PLAIN_ARRAY_ARGUMENTS
        self.exports: dict[str, Export] = {}
        # Rust struct name to JavaScript class name, for the types of arguments.
        self.classes: dict[str, str] = {}
        self.pending: list[tuple[str, str, list[Token], list[str], dict, bool]] = []
        lib = f"{WASM_SRC}/lib.rs"
        if lib not in sources:
            raise CheckError(f"{lib} not found")
        self.read_file(lib, [], set())
        # Methods and signatures last, once every exported struct is known.
        for args in self.pending:
            self.read_signature(*args)

    def read_file(self, path: str, cfg: list[str], seen: set[str]) -> None:
        if path in seen:
            raise CheckError(f"{path}: declared as a module twice")
        seen.add(path)
        tokens = rust_tokens(self.sources[path], path)
        self.read_items(tokens, 0, len(tokens), path, cfg, seen)

    def read_items(self, tokens: list[Token], i: int, end: int, path: str, cfg: list[str], seen: set[str],
                   impl: tuple[str, list[str]] | None = None) -> None:
        while i < end:
            attrs, i = read_attrs(tokens, i, path)
            if i >= end:
                break
            start = i
            public = False
            if tokens[i][1] == "pub":
                i += 1
                if i < end and tokens[i][1] == "(":
                    i = group_end(tokens, i, path)
                else:
                    public = True
            keywords = []
            while i < end and (
                tokens[i][1] in ("async", "unsafe", "extern", "default")
                or (tokens[i][1] == "const" and i + 1 < end and tokens[i + 1][1] in ("fn", "unsafe", "async", "extern"))
            ):
                keywords.append(tokens[i][1])
                i += 1
                if keywords[-1] == "extern" and i < end and tokens[i][0] == "str":
                    i += 1
            kind = tokens[i][1] if i < end else ""
            item_end = self.item_end(tokens, i, end, kind, path)
            item_cfg = cfg + cfgs(attrs)
            where = f"{path}:{tokens[start][2]}"
            if any(c == "test" for c in cfgs(attrs)):
                i = item_end
                continue
            if impl is not None:
                if kind == "fn":
                    keys = bindgen(attrs, "method", path) or {}
                    if public:
                        self.pending.append((where, impl[0] + ".", tokens[i:item_end], impl[1] + cfgs(attrs),
                                             keys, "async" in keywords))
                elif bindgen(attrs, "method", path) is not None:
                    raise CheckError(f"{where}: a `#[wasm_bindgen]` impl item that is not a method has no rule here")
                i = item_end
                continue
            position = {"fn": "fn", "impl": "impl", "struct": "struct"}.get(kind, "item")
            if "extern" in keywords and kind == "{":
                # An `extern "C"` block imports from JavaScript; nothing in it is exported.
                i = item_end
                continue
            keys = bindgen(attrs, position, path)
            if kind == "mod":
                self.read_module(tokens, i, item_end, path, item_cfg, seen, attrs)
            elif keys is None:
                pass
            elif kind == "fn":
                if not public:
                    raise CheckError(f"{where}: wasm-bindgen exports only a `pub` function")
                self.pending.append((where, "", tokens[i:item_end], item_cfg, keys, "async" in keywords))
            elif kind == "struct":
                self.read_struct(tokens, i, item_end, where, item_cfg, keys)
            elif kind == "impl":
                self.read_impl(tokens, i, item_end, path, item_cfg, seen, keys)
            elif "typescript_custom_section" not in keys:
                raise CheckError(f"{where}: `#[wasm_bindgen]` on `{kind}` has no rule in tools/check_release_api.py")
            i = item_end

    def item_end(self, tokens: list[Token], i: int, end: int, kind: str, path: str) -> int:
        """Past the item at `i`: its `;`, or its body's closing brace."""
        semicolon_only = kind in ("const", "static", "use", "type", "let")
        j = i
        while j < end:
            text = tokens[j][1]
            if tokens[j][0] == "punct" and text in ("(", "["):
                j = group_end(tokens, j, path)
                continue
            if tokens[j][0] == "punct" and text == "{":
                j = group_end(tokens, j, path)
                if not semicolon_only:
                    return j
                continue
            if tokens[j][0] == "punct" and text == ";":
                return j + 1
            j += 1
        if j > i:
            raise CheckError(f"{path}:{tokens[i][2]}: an item with no end")
        return end

    def read_module(self, tokens: list[Token], i: int, item_end: int, path: str, cfg: list[str], seen: set[str],
                    attrs: list[Attr]) -> None:
        if any(a.path == "path" for a in attrs):
            raise CheckError(f"{path}:{tokens[i][2]}: a `#[path]` module has no rule here")
        name = tokens[i + 1][1]
        if tokens[item_end - 1][1] == "}":
            body = i + 2
            self.read_items(tokens, body + 1, item_end - 1, path, cfg, seen)
            return
        here = path.rsplit("/", 1)[0]
        if not path.endswith(("/lib.rs", "/mod.rs")):
            here = path[: -len(".rs")]
        for candidate in (f"{here}/{name}.rs", f"{here}/{name}/mod.rs"):
            if candidate in self.sources:
                self.read_file(candidate, cfg, seen)
                return
        raise CheckError(f"{path}:{tokens[i][2]}: module `{name}` has no source file")

    def read_struct(self, tokens: list[Token], i: int, item_end: int, where: str, cfg: list[str],
                    keys: dict[str, str]) -> None:
        rust = tokens[i + 1][1]
        js = keys.get("js_name", rust)
        self.classes[rust] = js
        self.add(js, Export("class", where, cfg))
        body = next((j for j in range(i, item_end) if tokens[j][1] in ("{", "(")), None)
        if body is not None:
            for field in split_top(tokens[body + 1 : group_end(tokens, body, where) - 1], ",", angles=True):
                attrs, k = read_attrs(field, 0, where)
                if k < len(field) and field[k][1] == "pub" and not (k + 1 < len(field) and field[k + 1][1] == "("):
                    raise CheckError(
                        f"{where}: exported struct `{rust}` has a `pub` field, which wasm-bindgen exports as a "
                        "property; tools/check_release_api.py has no rule for one"
                    )

    def read_impl(self, tokens: list[Token], i: int, item_end: int, path: str, cfg: list[str], seen: set[str],
                  keys: dict[str, str]) -> None:
        brace = next(j for j in range(i, item_end) if tokens[j][1] == "{")
        head = [t for t in tokens[i + 1 : brace] if t[0] == "ident"]
        if any(t[1] in ("for", "where") for t in head) or not head:
            raise CheckError(f"{path}:{tokens[i][2]}: a `#[wasm_bindgen]` trait impl has no rule here")
        rust = head[-1][1]
        self.read_items(tokens, brace + 1, item_end - 1, path, cfg, seen, impl=(keys.get("js_class", rust), cfg))

    def add(self, key: str, export: Export) -> None:
        if key in self.exports:
            raise CheckError(f"{export.where}: `{key}` is exported twice (also {self.exports[key].where})")
        self.exports[key] = export

    def read_signature(self, where: str, prefix: str, tokens: list[Token], cfg: list[str], keys: dict[str, str],
                       is_async: bool) -> None:
        if is_async:
            raise CheckError(f"{where}: an exported `async fn` has no rule in tools/check_release_api.py")
        name = tokens[1][1]
        k = 2
        if tokens[k][1] == "<":
            raise CheckError(f"{where}: a generic export has no rule here")
        args_end = group_end(tokens, k, where)
        ret_tokens: list[Token] = []
        j = args_end
        if j < len(tokens) and tokens[j][1] == "->":
            j += 1
            while j < len(tokens) and tokens[j][1] not in ("{", ";", "where"):
                ret_tokens.append(tokens[j])
                j += 1
        static = True
        params: list[tuple[str, dict, str]] = []
        for raw in split_top(tokens[k + 1 : args_end - 1], ",", angles=True):
            attrs, p = read_attrs(raw, 0, where)
            pattern = raw[p:]
            colon = next((x for x, t in enumerate(pattern) if t[1] == ":"), None)
            names = [t[1] for t in (pattern if colon is None else pattern[:colon]) if t[0] == "ident"]
            if "self" in names:
                if bindgen(attrs, "param", where):
                    raise CheckError(f"{where}: an attribute on `self` has no rule here")
                static = False
                continue
            if colon is None:
                raise CheckError(f"{where}: an argument with no type")
            arg_keys = bindgen(attrs, "param", where) or {}
            rust_type = type_text(pattern[colon + 1 :])
            params.append((arg_keys.get("js_name", names[-1] if names else "?"), arg_keys, rust_type))
        out: list[Param] = []
        omittable = True
        for arg_name, arg_keys, rust_type in reversed(params):
            if "unchecked_param_type" in arg_keys and "unchecked_optional_param_type" in arg_keys:
                raise CheckError(f"{where}: `{arg_name}` has both param type attributes")
            if "unchecked_optional_param_type" in arg_keys or "unchecked_param_type" in arg_keys:
                # An override ends the run of omittable `Option` arguments
                # (`typescript_signature`), even an optional one.
                omittable = False
                optional = "unchecked_optional_param_type" in arg_keys
                ts = arg_keys["unchecked_optional_param_type" if optional else "unchecked_param_type"]
                out.append(Param(arg_name, optional, ts))
                continue
            inner = re.fullmatch(r"Option<(.*)>", rust_type)
            if inner:
                ts = f"{self.rust_ts(inner.group(1), where, argument=True)} | null"
                out.append(Param(arg_name, omittable, ts if omittable else f"{ts} | undefined"))
                continue
            omittable = False
            out.append(Param(arg_name, False, self.rust_ts(rust_type, where, argument=True)))
        out.reverse()
        if "unchecked_return_type" in keys:
            returns = keys["unchecked_return_type"]
        else:
            returns = self.rust_return(type_text(ret_tokens), where)
        js = keys.get("js_name", name)
        export = Export("function" if not prefix else "method", where, cfg, out, returns, static and bool(prefix))
        if not prefix and not static:
            raise CheckError(f"{where}: a free function with `self`")
        self.add(f"{prefix}{js}", export)

    def rust_return(self, rust: str, where: str) -> str:
        if not rust or rust == "()":
            return "void"
        result = re.fullmatch(r"(?:std::result::|core::result::)?Result<(.*),[^,<>]*>", rust)
        if result:
            rust = result.group(1)
            if rust == "()":
                return "void"
        option = re.fullmatch(r"Option<(.*)>", rust)
        if option:
            return f"{self.rust_ts(option.group(1), where)} | undefined"
        return self.rust_ts(rust, where)

    def rust_ts(self, rust: str, where: str, argument: bool = False) -> str:
        """The TypeScript wasm-bindgen writes for a Rust argument or return type."""
        mutable = re.match(r"^&(?:'[A-Za-z_]+ ?)?mut\b", rust) is not None
        rust = re.sub(r"^&(?:'[A-Za-z_]+ ?)?(?:mut\b ?)?", "", rust)
        bare = re.sub(r"^(?:::)?(?:js_sys|wasm_bindgen|std::string|alloc::string)::", "", rust)
        if bare in RUST_NUMBERS:
            return "number"
        if bare in RUST_BIGINTS:
            return "bigint"
        if bare in RUST_JS_TYPES:
            return RUST_JS_TYPES[bare]
        if bare in self.classes:
            return self.classes[bare]
        seq = re.fullmatch(r"\[(\w+)\]|(?:std::vec::)?Vec<(\w+)>|Box<\[(\w+)\]>", bare)
        if seq:
            elem = next(g for g in seq.groups() if g)
            if elem in RUST_SLICES:
                if argument and not mutable and self.plain_arrays:
                    plain = "bigint" if elem in RUST_BIGINT_ELEMENTS else "number"
                    return f"{RUST_SLICES[elem]} | {plain}[]"
                return RUST_SLICES[elem]
            if elem in ("String", "JsValue") or elem in self.classes:
                return f"{self.rust_ts(elem, where)}[]"
        raise CheckError(
            f"{where}: the Rust type `{rust}` has no TypeScript rule in tools/check_release_api.py; "
            "give it an `unchecked_*_type` or add a rule"
        )


def hand_written(sources: dict[str, str]) -> dict[str, str]:
    """The interfaces and types the crate writes out in `typescript_custom_section` text.

    By name, with their body. Sections that `include_str!` a generated file
    are left out: those are the schema's, compared as the schema.
    """
    out: dict[str, str] = {}
    for path, text in sorted(sources.items()):
        tokens = rust_tokens(text, path)
        i = 0
        while i < len(tokens):
            attrs, j = read_attrs(tokens, i, path)
            if j == i:
                i += 1
                continue
            section = any(
                a.path == "wasm_bindgen" and any(t[1] == "typescript_custom_section" for t in a.args or [])
                for a in attrs
            )
            if section:
                eq = next((k for k in range(j, len(tokens)) if tokens[k][1] in ("=", ";")), len(tokens) - 1)
                value = tokens[eq + 1] if tokens[eq][1] == "=" and eq + 1 < len(tokens) else ("", "", 0)
                if value[0] == "str":
                    for name, body in ts_declarations(value[1], path).items():
                        if name in out:
                            raise CheckError(f"{path}: `{name}` is written out twice")
                        out[name] = body
                elif value[1] != "include_str":
                    raise CheckError(
                        f"{path}:{tokens[i][2]}: a `typescript_custom_section` that is neither a string literal "
                        "nor `include_str!` has no rule here"
                    )
            i = j
    return out


TS_DECLARATION = re.compile(r"\bexport\s+(interface|type)\s+([A-Za-z_$][\w$]*)\s*(\{|=)")


def ts_declarations(text: str, where: str) -> dict[str, str]:
    """`export interface X {...}` as `{...}`, and `export type X = T;` as `T`."""
    text = re.sub(r"/\*.*?\*/|//[^\n]*", " ", text, flags=re.DOTALL)
    out = {}
    pos = 0
    while m := TS_DECLARATION.search(text, pos):
        if m.group(1) == "interface":
            depth, k = 0, m.end() - 1
            for k in range(m.end() - 1, len(text)):
                depth += {"{": 1, "}": -1}.get(text[k], 0)
                if depth == 0:
                    break
            if depth:
                raise CheckError(f"{where}: interface {m.group(2)} is not closed")
            out[m.group(2)] = text[m.end() - 1 : k + 1]
            pos = k + 1
        else:
            stop = text.find(";", m.end())
            if stop < 0:
                raise CheckError(f"{where}: type {m.group(2)} has no `;`")
            out[m.group(2)] = text[m.end() : stop]
            pos = stop + 1
    return out


# ------------------------------------------------------- TypeScript types

TS_TOKEN = re.compile(r'\s*("(?:[^"\\]|\\.)*"|\'(?:[^\'\\]|\\.)*\'|-?[0-9][0-9.]*|[A-Za-z_$][\w$]*|=>|[^\sA-Za-z_$0-9])')


class TsType:
    """A parsed TypeScript type: one member of a union.

    `kind` is `name` (with `args`), `literal`, `array` (one arg), `tuple`
    (its elements in `args`) or `object` (its `fields`).
    """

    def __init__(self, kind: str, text: str, args: list[list[TsType]] | None = None,
                 fields: dict[str, tuple[bool, list[TsType]]] | None = None) -> None:
        self.kind = kind
        self.text = text
        self.args = args or []
        self.fields = fields or {}

    def key(self) -> tuple:
        if self.kind == "tuple":
            return ("tuple", len(self.args))
        if self.kind in ("array", "object"):
            return (self.kind,)
        return (self.kind, self.text)

    def show(self) -> str:
        if self.kind == "name":
            return self.text + (f"<{', '.join(show(a) for a in self.args)}>" if self.args else "")
        if self.kind == "array":
            inner = show(self.args[0])
            return f"({inner})[]" if len(self.args[0]) > 1 else f"{inner}[]"
        if self.kind == "tuple":
            return "[" + ", ".join(show(a) for a in self.args) + "]"
        if self.kind == "object":
            return "{ " + "; ".join(f"{k}{'?' if o else ''}: {show(t)}" for k, (o, t) in self.fields.items()) + " }"
        return self.text


def show(union: list[TsType]) -> str:
    return " | ".join(m.show() for m in union)


class TsParser:
    def __init__(self, text: str, where: str) -> None:
        self.where = where
        self.tokens = []
        pos = 0
        text = text.strip()
        while pos < len(text):
            m = TS_TOKEN.match(text, pos)
            if not m:
                raise CheckError(
                    f"{where}: cannot read the TypeScript type {text!r}; rewrite the type in a form "
                    "tools/check_release_api.py reads, or add a rule there"
                )
            self.tokens.append(m.group(1))
            pos = m.end()
            while pos < len(text) and text[pos].isspace():
                pos += 1
        self.i = 0
        self.text = text

    def peek(self) -> str:
        return self.tokens[self.i] if self.i < len(self.tokens) else ""

    def take(self, expected: str | None = None) -> str:
        tok = self.peek()
        if not tok or (expected is not None and tok != expected):
            raise CheckError(
                f"{self.where}: cannot read the TypeScript type {self.text!r} (at {tok!r}); rewrite the type "
                "in a form tools/check_release_api.py reads, or add a rule there"
            )
        self.i += 1
        return tok

    def whole(self) -> list[TsType]:
        out = self.union()
        if self.peek():
            self.take("")
        return out

    def union(self) -> list[TsType]:
        if self.peek() == "|":
            self.take()
        members = self.postfix()
        while self.peek() == "|":
            self.take()
            members += self.postfix()
        seen: dict[tuple, TsType] = {}
        for m in members:
            seen.setdefault(m.key(), m)
        if len(seen) != len(members):
            # Two arrays, objects or tuples of one length in a union: the
            # comparison pairs members by kind, so it has no rule for these.
            raise CheckError(f"{self.where}: a union with two members of one kind has no rule here: {self.text!r}")
        return members

    def postfix(self) -> list[TsType]:
        out = self.primary()
        while self.peek() == "[" and self.i + 1 < len(self.tokens) and self.tokens[self.i + 1] == "]":
            self.take()
            self.take()
            out = [TsType("array", "[]", [out])]
        return out

    def primary(self) -> list[TsType]:
        tok = self.peek()
        if tok == "(":
            self.take()
            inner = self.union()
            self.take(")")
            return inner
        if tok == "{":
            return [TsType("object", "{}", fields=self.fields())]
        if tok == "[":
            self.take()
            elems = []
            while self.peek() != "]":
                elems.append(self.union())
                if self.peek() == ",":
                    self.take()
            self.take("]")
            return [TsType("tuple", "[]", elems)]
        if tok[:1] in ('"', "'") or tok[:1].isdigit() or tok[:1] == "-":
            self.take()
            return [TsType("literal", tok.replace("'", '"'))]
        if re.fullmatch(r"[A-Za-z_$][\w$]*", tok or "") and tok not in ("readonly", "typeof", "keyof"):
            self.take()
            name = tok
            while self.peek() == ".":
                self.take()
                name += "." + self.take()
            args = []
            if self.peek() == "<":
                self.take()
                args.append(self.union())
                while self.peek() == ",":
                    self.take()
                    args.append(self.union())
                self.take(">")
            if name == "Array" and len(args) == 1:
                return [TsType("array", "[]", args)]
            return [TsType("name", name, args)]
        self.take("")
        return []

    def fields(self) -> dict[str, tuple[bool, list[TsType]]]:
        self.take("{")
        out: dict[str, tuple[bool, list[TsType]]] = {}
        while self.peek() != "}":
            name = self.take()
            if not re.fullmatch(r"[A-Za-z_$][\w$]*", name) or name == "readonly":
                raise CheckError(
                    f"{self.where}: a member this script has no rule for in {self.text!r} ({name!r}); rewrite "
                    "the type or add a rule to tools/check_release_api.py"
                )
            optional = self.peek() == "?"
            if optional:
                self.take()
            self.take(":")
            if name in out:
                raise CheckError(f"{self.where}: `{name}` declared twice in {self.text!r}")
            out[name] = (optional, self.union())
            if self.peek() in (";", ","):
                self.take()
        self.take("}")
        return out


def ts_parse(text: str, where: str) -> list[TsType]:
    return TsParser(text, where).whole()


def compare_ts(old: list[TsType], new: list[TsType], direction: Direction, where: str) -> list[str]:
    """Every way a TypeScript type broke a caller, under the npm rules.

    Input (what a caller passes): each member the old type accepted is still
    accepted, so nothing is narrowed. Output (what a caller is given): no
    `null`, `undefined`, `void`, `any` or `unknown` member the old type lacked,
    so it may not become empty, and at least one old member that is a value
    kept, so it is not another type (an old `void` or `undefined` has none to
    keep). A new member of an output type is a new variant, which
    passes. Members kept on both sides are compared inside, the same way.
    """
    problems: list[str] = []
    old_keys = {m.key(): m for m in old}
    new_keys = {m.key(): m for m in new}
    new_any = any(m.kind == "name" and m.text in TS_ANY for m in new)
    if direction.input and not new_any:
        for key, om in old_keys.items():
            if key in new_keys:
                continue
            if om.kind == "literal" and om.text.startswith('"') and ("name", "string") in new_keys:
                continue
            problems.append(f"{where}: narrowed, no longer accepts `{om.show()}` (was `{show(old)}`, now `{show(new)}`)")
    if direction.output:
        for key, nm in new_keys.items():
            if key not in old_keys and nm.kind == "name" and nm.text in TS_EMPTY | TS_ANY:
                problems.append(f"{where}: may now be empty, gained `{nm.text}` (was `{show(old)}`, now `{show(new)}`)")
        # Only a member that is a value counts as kept: `Probe | null` to
        # `Foo | null` is another type. An old type with no such member
        # (`void`, `undefined`) has nothing to keep, so giving a value back
        # where it gave none passes.
        values = {k: om for k, om in old_keys.items() if not (om.kind == "name" and om.text in TS_EMPTY)}
        kept = [k for k in values if k in new_keys] + [
            k for k, om in values.items()
            if om.kind == "literal" and om.text.startswith('"') and ("name", "string") in new_keys
        ]
        if values and not kept and not any(m.kind == "name" and m.text in TS_ANY for m in old):
            problems.append(f"{where}: changed type, was `{show(old)}`, now `{show(new)}`")
    for key, om in old_keys.items():
        nm = new_keys.get(key)
        if nm is None:
            continue
        if om.kind == "object":
            problems += compare_fields(om.fields, nm.fields, direction, where)
        elif len(om.args) != len(nm.args):
            problems.append(f"{where}: `{om.show()}` is now `{nm.show()}`")
        else:
            for n, (oa, na) in enumerate(zip(om.args, nm.args)):
                label = "[]" if om.kind == "array" else f"<{n}>" if om.kind == "name" else f"[{n}]"
                problems += compare_ts(oa, na, direction, f"{where}{label}")
    return problems


def compare_fields(old: dict[str, tuple[bool, list[TsType]]], new: dict[str, tuple[bool, list[TsType]]],
                   direction: Direction, where: str) -> list[str]:
    """An object type's or interface's fields, under the schema's property rules."""
    problems = []
    for name, (optional, ts) in old.items():
        if name not in new:
            problems.append(f"{where}.{name}: field removed")
            continue
        now_optional, now = new[name]
        if direction.input and optional and not now_optional:
            problems.append(f"{where}.{name}: now required on an input type")
        if direction.output and not optional and now_optional:
            problems.append(f"{where}.{name}: no longer required on an output type")
        problems += compare_ts(ts, now, direction, f"{where}.{name}")
    if direction.input:
        for name, (optional, _) in new.items():
            if name not in old and not optional:
                problems.append(f"{where}.{name}: a new required field on an input type")
    return problems


def check_exports(old: Crate, new: Crate) -> list[str]:
    """Every export of the tag's crate that the working tree's removed or broke.

    Removed or renamed (a JavaScript name the tag had and the working tree
    does not), moved behind a `cfg` it was not behind, turned from a method
    into a static one or back; an argument removed, a new required argument,
    an optional argument made required, an argument's type narrowed; a return
    type that may now be empty or is another type. A new export, and a new
    optional argument after the last one, pass.
    """
    problems = []
    takes = Direction(True, False)
    gives = Direction(False, True)
    for key, was in sorted(old.exports.items()):
        now = new.exports.get(key)
        label = f"{was.kind} `{key}`"
        if now is None:
            problems.append(f"{label} removed or renamed (the tag exports it from {was.where})")
            continue
        if now.kind != was.kind:
            problems.append(f"{label} is now a {now.kind}")
            continue
        added = sorted(now.cfg - was.cfg)
        if added:
            problems.append(f"{label} is now behind cfg({', '.join(added)}), which it was not")
        if now.static != was.static:
            problems.append(f"{label} is now {'static' if now.static else 'an instance method'}")
        if was.kind == "class":
            continue
        for n, arg in enumerate(was.params):
            where = f"{label} argument {n + 1} (`{arg.name}`)"
            if n >= len(now.params):
                problems.append(f"{where} removed")
                continue
            after = now.params[n]
            if arg.optional and not after.optional:
                problems.append(f"{where}: optional argument made required")
            problems += compare_ts(ts_parse(arg.ts, f"{was.where} {where}"), ts_parse(after.ts, f"{now.where} {where}"),
                                   takes, where)
        for n, arg in enumerate(now.params[len(was.params):], start=len(was.params)):
            if not arg.optional:
                problems.append(f"{label} argument {n + 1} (`{arg.name}`): a new required argument")
        where = f"{label} return"
        problems += compare_ts(ts_parse(was.returns, f"{was.where} {where}"), ts_parse(now.returns, f"{now.where} {where}"),
                               gives, where)
    return problems


def check_hand_written_fields(old: dict[str, str], new: dict[str, str], params: set[str], returns: set[str]) -> list[str]:
    """The crate's written-out interfaces, field by field, as the schema's types are.

    One a parameter type names is input; one a return type names is output;
    one both or neither name gets both rules.
    """
    problems = []
    for name, body in sorted(old.items()):
        if name not in new:
            problems.append(f"hand-written `{name}` removed or renamed")
            continue
        is_input, is_output = name in params, name in returns
        direction = Direction(is_input or not is_output, is_output or not is_input)
        problems += compare_ts(ts_parse(body, f"baseline {name}"), ts_parse(new[name], name), direction, name)
    return problems


# ------------------------------------------------------------------ renames

GENERATOR = "tools/gen_api_declarations.py"


def parse_renames(text: str, where: str) -> dict[str, str]:
    """`RENAMES` in the declaration generator: Rust names to TypeScript names."""
    try:
        tree = ast.parse(text)
    except SyntaxError as err:
        raise CheckError(f"{where}: not Python: {err}") from err
    for node in tree.body:
        target = node.target if isinstance(node, ast.AnnAssign) else (
            node.targets[0] if isinstance(node, ast.Assign) and len(node.targets) == 1 else None)
        if isinstance(target, ast.Name) and target.id == "RENAMES" and node.value is not None:
            try:
                value = ast.literal_eval(node.value)
            except ValueError as err:
                raise CheckError(f"{where}: `RENAMES` is not a literal dict") from err
            if not isinstance(value, dict) or not all(isinstance(k, str) and isinstance(v, str) for k, v in value.items()):
                raise CheckError(f"{where}: `RENAMES` is not a dict of strings")
            return value
    raise CheckError(f"{where}: no `RENAMES = {{...}}` found")


def check_renames(old: dict[str, str], new: dict[str, str], old_defs: Iterable[str]) -> list[str]:
    """A TypeScript name the tag declared that a RENAMES change takes away.

    A key removed or given another value renames that type; a new key for a
    definition the tag already declared renames it too. A new key for a new
    definition passes.
    """
    problems = []
    for rust, ts in sorted(old.items()):
        if rust not in new:
            problems.append(f"RENAMES[{rust!r}] removed: the TypeScript name `{ts}` becomes `{rust}`")
        elif new[rust] != ts:
            problems.append(f"RENAMES[{rust!r}]: the TypeScript name `{ts}` is now `{new[rust]}`")
    for rust in sorted(set(new) - set(old)):
        if rust in set(old_defs):
            problems.append(f"RENAMES[{rust!r}] added: the TypeScript name `{rust}` the tag declared becomes `{new[rust]}`")
    return problems


# ------------------------------------------------------------------- main


def git_show(root: Path, rev: str, path: str) -> str:
    try:
        out = subprocess.run(
            ["git", "-C", str(root), "show", f"{rev}:{path}"],
            check=True,
            capture_output=True,
        ).stdout
    except subprocess.CalledProcessError as err:
        detail = err.stderr.decode("utf-8", "replace").strip()
        raise CheckError(f"git show {rev}:{path} failed: {detail}") from err
    return out.decode("utf-8")


def read(root: Path, path: str) -> str:
    try:
        return (root / path).read_text(encoding="utf-8")
    except OSError as err:
        raise CheckError(f"cannot read {path}: {err}") from err


def load_json(text: str, where: str) -> dict:
    try:
        value = json.loads(text)
    except json.JSONDecodeError as err:
        raise CheckError(f"{where} is not JSON: {err}") from err
    if not isinstance(value, dict):
        raise CheckError(f"{where} is not a JSON object")
    return value


def git_ls(root: Path, rev: str, path: str) -> list[str]:
    try:
        out = subprocess.run(
            ["git", "-C", str(root), "ls-tree", "-r", "--name-only", rev, "--", path],
            check=True,
            capture_output=True,
        ).stdout
    except subprocess.CalledProcessError as err:
        detail = err.stderr.decode("utf-8", "replace").strip()
        raise CheckError(f"git ls-tree {rev} {path} failed: {detail}") from err
    return [line for line in out.decode("utf-8").splitlines() if line.endswith(".rs")]


def check_hand_written(sources: dict[str, str]) -> None:
    """Each HAND_WRITTEN name is still an interface the wasm crate declares."""
    text = "\n".join(sources.values())
    for name in sorted(HAND_WRITTEN):
        if not re.search(rf"export (interface|type) {re.escape(name)}\b", text):
            raise CheckError(
                f"HAND_WRITTEN names {name}, which {WASM_SRC} no longer declares; drop it from the list"
            )


def host_roots(sent: list[str], sources: dict[str, str], schema: dict, where: str) -> HostRoots:
    """One side's roots: `SENT`, the wasm attributes' parameter and return
    types, each closed over the written-out interfaces they name, and the
    thrown type."""
    params, returns = wasm_types(sources.values())
    hand = hand_written(sources)
    known = set(definitions(schema, where)) | set(hand)
    return HostRoots(
        sent,
        close_over_hand_written(params, hand, known),
        close_over_hand_written(returns, hand, known),
        thrown_types(sources.values()),
    )


def run(root: Path, baseline: str) -> tuple[list[str], str]:
    """(problems, summary of how the types were classified)."""
    old_schema = load_json(git_show(root, baseline, SCHEMA), f"{baseline}:{SCHEMA}")
    new_schema = load_json(read(root, SCHEMA), SCHEMA)
    old_sources = {p: git_show(root, baseline, p) for p in git_ls(root, baseline, WASM_SRC)}
    new_sources = {
        str(p.relative_to(root)): p.read_text(encoding="utf-8") for p in sorted((root / WASM_SRC).rglob("*.rs"))
    }
    check_hand_written(new_sources)
    if not thrown_types(new_sources.values()):
        raise CheckError(
            f"{WASM_SRC} has no `fn throw(e: fieldglass::<Type>)`, which says what the browser host throws; "
            "update THROW_FN in tools/check_release_api.py"
        )
    old_roots = host_roots(
        parse_sent(git_show(root, baseline, API_RULES), f"{baseline}:{API_RULES}"), old_sources, old_schema,
        "baseline schema",
    )
    new_roots = host_roots(parse_sent(read(root, API_RULES), API_RULES), new_sources, new_schema, "schema")
    old_pkg = load_json(git_show(root, baseline, PACKAGE), f"{baseline}:{PACKAGE}")
    new_pkg = load_json(read(root, PACKAGE), PACKAGE)
    problems = [f"{SCHEMA}: {p}" for p in check_schema(old_schema, new_schema, old_roots, new_roots)]
    old_bindgen = bindgen_version(git_show(root, baseline, LOCKFILE), f"{baseline}:{LOCKFILE}")
    new_bindgen = bindgen_version(read(root, LOCKFILE), LOCKFILE)
    problems += [
        f"{WASM_SRC}: {p}"
        for p in check_exports(Crate(old_sources, old_bindgen), Crate(new_sources, new_bindgen))
    ]
    both = old_roots | new_roots
    problems += [
        f"{WASM_SRC}: {p}"
        for p in check_hand_written_fields(hand_written(old_sources), hand_written(new_sources), both.params, both.returns)
    ]
    problems += [
        f"{GENERATOR}: {p}"
        for p in check_renames(
            parse_renames(git_show(root, baseline, GENERATOR), f"{baseline}:{GENERATOR}"),
            parse_renames(read(root, GENERATOR), GENERATOR),
            definitions(old_schema, "baseline schema"),
        )
    ]
    problems += [f"{PACKAGE}: {p}" for p in check_contributes(old_pkg, new_pkg)]
    return problems, direction_table(old_schema, new_schema, old_roots, new_roots)


def read_release_type(text: str) -> str:
    """The setting, read as semver.yml reads it: `#` lines dropped, spaces removed."""
    return "".join("".join(line.split()) for line in text.splitlines() if not line.startswith("#"))


def workspace_major(root: Path) -> int:
    """The major of `fieldglass-core`'s version, the one semver.yml reads."""
    try:
        core = tomllib.loads(read(root, "crates/fieldglass-core/Cargo.toml"))
        version = core["package"]["version"]
        if isinstance(version, dict) and version.get("workspace") is True:
            version = tomllib.loads(read(root, WORKSPACE_MANIFEST))["workspace"]["package"]["version"]
        return int(str(version).split(".")[0])
    except (KeyError, ValueError, tomllib.TOMLDecodeError) as err:
        raise CheckError(f"could not read the fieldglass-core version: {err!r}") from err


def breaks_allowed(setting: str, major: int) -> bool:
    """Whether the next release may break, mirroring semver.yml's mapping.

    While the major is 0, `patch` is checked as cargo's `minor` (no break)
    and `minor` as `major` (a break is allowed). From 1.0, only `major` allows
    one. Any other value is an error, as it is there.
    """
    if major == 0:
        allowed = {"patch": False, "minor": True}
    else:
        allowed = {"patch": False, "minor": False, "major": True}
    if setting not in allowed:
        raise CheckError(
            f"{RELEASE_TYPE} must be one of {sorted(allowed)} while the workspace major is {major}, got {setting!r}"
        )
    return allowed[setting]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--baseline", required=True, help="the tag to compare with (semver_ci.py baseline)")
    parser.add_argument("--root", type=Path, default=REPO, help=argparse.SUPPRESS)
    args = parser.parse_args(argv)
    try:
        setting = read_release_type(read(args.root, RELEASE_TYPE))
        allowed = breaks_allowed(setting, workspace_major(args.root))
        problems, table = run(args.root, args.baseline)
    except CheckError as err:
        print(f"::error::{err}", file=sys.stderr)
        return 1
    print(f"Compared with {args.baseline}; next release {setting} ({RELEASE_TYPE}).\n{table}")
    if problems and allowed:
        # The cycle that may break: report each one so review sees it, as
        # the Public API job's mapped `--release-type` lets its own through.
        for p in problems:
            print(f"::warning::{p}", file=sys.stderr)
        print(
            f"{len(problems)} break(s) against {args.baseline}, allowed because {RELEASE_TYPE} says "
            f"{setting}. Each needs a CHANGELOG entry.",
            file=sys.stderr,
        )
        return 0
    if problems:
        for p in problems:
            print(f"::error::{p}", file=sys.stderr)
        print(
            f"{len(problems)} break(s) against {args.baseline}. A patch may only add to these "
            "surfaces (conventions, ADR-0018); a break goes to the next minor.",
            file=sys.stderr,
        )
        return 1
    print("No break in the npm API schema or the extension's contributions.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
