#!/usr/bin/env python3
"""Unit tests for tools/check_native_declarations.py.

    python3 tools/test_check_native_declarations.py

What is tested is *when it fails*, over synthetic pairs of files — a test that
only ran the real repo would pass just as well against a checker that returned no
problems ever. The four directions are: a missing method, a mistyped optional, a
`| null` on something napi returns as `undefined`, and a stale allowlist entry.
A fifth covers the API types the addon returns through serde (#574): a name a
generated signature uses must be one the generated declarations export. A sixth
covers the wire contract itself (#574): an object the addon returns may not
leave a key out, and one marked `use_nullable` must be declared `T | null`.
"""

from __future__ import annotations

import importlib.util
import tempfile
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "check_native_declarations",
    Path(__file__).resolve().parent / "check_native_declarations.py",
)
chk = importlib.util.module_from_spec(spec)
spec.loader.exec_module(chk)


class Synthetic(unittest.TestCase):
    """Run `check` against a written pair of files."""

    def run_on(
        self,
        generated: str,
        handwritten: str,
        known: set[str] | None = None,
        api: str = "",
        inputs: dict[str, str] | None = None,
    ):
        real = (
            chk.GENERATED,
            chk.HANDWRITTEN,
            chk.API_GENERATED,
            chk.KNOWN_NULLABLE,
            chk.IGNORED_GENERATED,
            chk.INPUT_OBJECTS,
        )
        with tempfile.TemporaryDirectory() as tmp:
            g, h = Path(tmp) / "index.d.ts", Path(tmp) / "native.ts"
            a = Path(tmp) / "api.generated.ts"
            g.write_text(generated, encoding="utf-8")
            h.write_text(handwritten, encoding="utf-8")
            a.write_text(api, encoding="utf-8")
            try:
                chk.GENERATED, chk.HANDWRITTEN, chk.API_GENERATED = g, h, a
                chk.KNOWN_NULLABLE = known if known is not None else set()
                chk.IGNORED_GENERATED = {}
                # `O` below has an optional field, which only an object a caller
                # *sends* may have; the tests about returned objects pass `{}`.
                chk.INPUT_OBJECTS = inputs if inputs is not None else {"O": "an input"}
                return chk.check()
            finally:
                (
                    chk.GENERATED,
                    chk.HANDWRITTEN,
                    chk.API_GENERATED,
                    chk.KNOWN_NULLABLE,
                    chk.IGNORED_GENERATED,
                    chk.INPUT_OBJECTS,
                ) = real

    GEN = """
export declare class H {
  static open(p: string): H
  read(): number
}
export declare function ping(x: string): string
export interface O {
  a: string
  b?: number
}
"""
    HAND = """
export interface H {
  read(): number;
}
export interface HCtor {
  open(p: string): H;
}
export interface FieldglassNative {
  ping(x: string): string;
}
export interface O {
  a: string;
  b?: number;
}
"""

    def test_a_matching_pair_passes(self):
        self.assertEqual(self.run_on(self.GEN, self.HAND), [])

    def test_a_missing_method_is_refused(self):
        hand = self.HAND.replace("  read(): number;\n", "")
        problems = self.run_on(self.GEN, hand)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("H.read", problems[0])

    def test_a_missing_static_is_refused(self):
        hand = self.HAND.replace("  open(p: string): H;\n", "")
        problems = self.run_on(self.GEN, hand)
        self.assertTrue(any("H.open" in p for p in problems), problems)

    def test_an_optional_declared_required_is_refused(self):
        hand = self.HAND.replace("  b?: number;", "  b: number;")
        problems = self.run_on(self.GEN, hand)
        self.assertTrue(any("optional" in p and "required" in p for p in problems), problems)

    def test_a_null_union_on_an_optional_is_refused(self):
        # The #288 shape, and the whole reason this checker exists.
        hand = self.HAND.replace("  b?: number;", "  b: number | null;")
        problems = self.run_on(self.GEN, hand)
        self.assertTrue(any("#288" in p for p in problems), problems)

    def test_a_known_divergence_is_allowed(self):
        hand = self.HAND.replace("  b?: number;", "  b: number | null;")
        self.assertEqual(self.run_on(self.GEN, hand, known={"O.b"}), [])

    def test_a_stale_known_entry_is_refused(self):
        # The ratchet's second direction: a fixed field must leave the list.
        problems = self.run_on(self.GEN, self.HAND, known={"O.b"})
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("stale", problems[0])

    def test_a_field_missing_from_an_object_view_is_allowed(self):
        # A hand-written object type is a *view*: a field nothing reads need not
        # be declared. Completeness is checked for methods, not fields.
        hand = self.HAND.replace("  a: string;\n", "")
        self.assertEqual(self.run_on(self.GEN, hand), [])

    def test_an_inherited_method_counts_as_declared(self):
        hand = """
export interface Base {
  read(): number;
}
export interface H extends Base {
}
export interface HCtor {
  open(p: string): H;
}
export interface FieldglassNative {
  ping(x: string): string;
}
export interface O {
  a: string;
  b?: number;
}
"""
        self.assertEqual(self.run_on(self.GEN, hand), [])

    def test_a_narrowed_string_union_is_allowed(self):
        gen = self.GEN.replace("  a: string\n", "  a: string\n")
        hand = self.HAND.replace('  a: string;', '  a: "x" | "y";')
        self.assertEqual(self.run_on(gen, hand), [])

    def test_a_narrowing_keeps_the_null_napi_sends(self):
        # A nullable `string` narrowed to a literal union must stay nullable;
        # dropping the `| null` is the #288 shape, and so is adding one.
        gen = self.NULLABLE_GEN.replace("  a: string\n", "  a: string | null\n")
        kept = self.NULLABLE_HAND.replace('  a: string;', '  a: "x" | "y" | null;')
        self.assertEqual(self.run_on(gen, kept, inputs={}), [])
        dropped = self.NULLABLE_HAND.replace('  a: string;', '  a: "x" | "y";')
        problems = self.run_on(gen, dropped, inputs={})
        self.assertTrue(any("O.a" in p and "string | null" in p for p in problems), problems)
        added = self.NULLABLE_HAND.replace('  a: string;', '  a: "x" | "y" | null;')
        problems = self.run_on(self.NULLABLE_GEN, added, inputs={})
        self.assertTrue(any("O.a" in p for p in problems), problems)

    def test_a_real_type_divergence_is_refused(self):
        hand = self.HAND.replace("  a: string;", "  a: number;")
        problems = self.run_on(self.GEN, hand)
        self.assertTrue(any("declares `number`" in p for p in problems), problems)

    # A method returning an API type through serde (#574): napi writes the name
    # from `ts_return_type` and declares nothing for it.
    SERDE_GEN = GEN.replace("  read(): number\n", "  read(): number\n  info(i: number): MessageInfo\n")
    SERDE_HAND = HAND.replace("  read(): number;\n", "  read(): number;\n  info(i: number): MessageInfo;\n")

    def test_a_serde_return_type_the_api_declares_passes(self):
        api = "export interface MessageInfo {\n  edition: number | null;\n}\n"
        self.assertEqual(self.run_on(self.SERDE_GEN, self.SERDE_HAND, api=api), [])

    def test_a_serde_return_type_nothing_declares_is_refused(self):
        problems = self.run_on(self.SERDE_GEN, self.SERDE_HAND, api="export interface Other {}\n")
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("`MessageInfo`", problems[0])

    def test_a_capitalized_string_literal_is_not_a_type_name(self):
        gen = self.GEN.replace("  read(): number\n", '  read(): "Linear" | \'Log\'\n')
        hand = self.HAND.replace("  read(): number;\n", '  read(): "Linear" | "Log";\n')
        self.assertEqual(self.run_on(gen, hand), [])

    def test_a_name_only_in_a_comment_does_not_count_as_declared(self):
        api = "// export interface MessageInfo {}\n"
        problems = self.run_on(self.SERDE_GEN, self.SERDE_HAND, api=api)
        self.assertTrue(any("`MessageInfo`" in p for p in problems), problems)

    # The wire contract (#574): what the addon returns carries every key.
    NULLABLE_GEN = GEN.replace("  b?: number\n", "  b: number | null\n  c: Array<number> | null\n")
    NULLABLE_HAND = HAND.replace("  b?: number;", "  b: number | null;\n  c: number[] | null;")

    def test_a_returned_object_with_an_optional_field_is_refused(self):
        problems = self.run_on(self.GEN, self.HAND, inputs={})
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("O.b", problems[0])
        self.assertIn("leaves the key out", problems[0])

    def test_a_nullable_returned_object_declared_nullable_passes(self):
        self.assertEqual(self.run_on(self.NULLABLE_GEN, self.NULLABLE_HAND, inputs={}), [])

    def test_a_nullable_field_declared_optional_is_refused(self):
        # The addon writes `null` under the key; `field?: T` would have a caller
        # guard with `=== undefined` and miss it.
        hand = self.NULLABLE_HAND.replace("  b: number | null;", "  b?: number;")
        problems = self.run_on(self.NULLABLE_GEN, hand, inputs={})
        self.assertTrue(any("O.b" in p and "optional" in p for p in problems), problems)

    def test_a_nullable_field_declared_without_null_is_refused(self):
        hand = self.NULLABLE_HAND.replace("  b: number | null;", "  b: number;")
        problems = self.run_on(self.NULLABLE_GEN, hand, inputs={})
        self.assertTrue(any("declares `number`" in p for p in problems), problems)

    def test_a_stale_input_entry_is_refused(self):
        problems = self.run_on(self.GEN, self.HAND, inputs={"O": "an input", "Gone": "x"})
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("Gone", problems[0])
        self.assertIn("stale", problems[0])

    def test_an_unparsable_generated_file_is_refused_not_passed(self):
        problems = self.run_on("// nothing at all\n", self.HAND)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("stopped measuring", problems[0])


class Signatures(unittest.TestCase):
    """Property 6 (#2224): a declared method's parameters match the generated ones."""

    run_on = Synthetic.run_on

    GEN = """
export declare class H {
  read(i: number, opts?: Opts | undefined | null): Array<number>
  stat(a: string, b: number | undefined): void
}
export declare function f(x: string, y?: number | undefined | null): string
export interface Opts {
  a: string | null
}
"""
    HAND = """
export interface H {
  read(i: number, opts?: Opts | null): number[];
  stat(a: string, b: number | undefined): void;
}
export interface FieldglassNative {
  f(x: string, y?: number | null): string;
}
export interface Opts {
  a: string | null;
}
"""

    def test_napi_spelling_of_an_identical_signature_passes(self):
        # `| undefined | null` against `| null`, `Array<T>` against `T[]`, and a
        # hand-written signature split over lines.
        self.assertEqual(self.run_on(self.GEN, self.HAND, inputs={}), [])
        hand = self.HAND.replace(
            "  read(i: number, opts?: Opts | null): number[];",
            "  read(\n    i: number,\n    opts?: Opts | null,\n  ): number[];",
        )
        self.assertEqual(self.run_on(self.GEN, hand, inputs={}), [])

    def test_union_order_does_not_matter(self):
        hand = self.HAND.replace("opts?: Opts | null", "opts?: null | Opts")
        self.assertEqual(self.run_on(self.GEN, hand, inputs={}), [])

    def test_an_added_parameter_is_refused(self):
        gen = self.GEN.replace("read(i: number,", "read(i: number, extra: string,")
        problems = self.run_on(gen, self.HAND, inputs={})
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("H.read", problems[0])
        self.assertIn("3 parameter(s)", problems[0])

    def test_a_removed_parameter_is_refused(self):
        hand = self.HAND.replace("read(i: number, opts?: Opts | null)", "read(i: number)")
        problems = self.run_on(self.GEN, hand, inputs={})
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("2 parameter(s) and native.ts declares 1", problems[0])

    def test_an_optional_declared_required_is_refused(self):
        hand = self.HAND.replace("opts?: Opts | null", "opts: Opts | null")
        problems = self.run_on(self.GEN, hand, inputs={})
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("H.read(opts)", problems[0])
        self.assertIn("optional", problems[0])

    def test_a_required_declared_optional_is_refused(self):
        hand = self.HAND.replace("read(i: number,", "read(i?: number,")
        problems = self.run_on(self.GEN, hand, inputs={})
        self.assertTrue(any("H.read(i)" in p for p in problems), problems)

    def test_a_renamed_parameter_is_refused(self):
        hand = self.HAND.replace("read(i: number", "read(index: number")
        problems = self.run_on(self.GEN, hand, inputs={})
        self.assertTrue(any("`i`" in p and "`index`" in p for p in problems), problems)

    def test_a_changed_parameter_type_is_refused(self):
        hand = self.HAND.replace("read(i: number", "read(i: string")
        problems = self.run_on(self.GEN, hand, inputs={})
        self.assertTrue(any("H.read(i)" in p and "`string`" in p for p in problems), problems)

    def test_undefined_is_kept_on_a_required_parameter(self):
        hand = self.HAND.replace("stat(a: string, b: number | undefined)", "stat(a: string, b: number)")
        problems = self.run_on(self.GEN, hand, inputs={})
        self.assertTrue(any("H.stat(b)" in p for p in problems), problems)

    def test_a_changed_return_type_is_refused(self):
        hand = self.HAND.replace("): number[];", "): string[];")
        problems = self.run_on(self.GEN, hand, inputs={})
        self.assertTrue(any("returns" in p for p in problems), problems)

    def test_an_inherited_signature_is_compared(self):
        hand = (
            self.HAND.replace("export interface H {", "export interface Base {")
            .replace("export interface FieldglassNative", "export interface H extends Base {}\nexport interface FieldglassNative")
            .replace("read(i: number,", "read(")
        )
        problems = self.run_on(self.GEN, hand, inputs={})
        self.assertTrue(any("H.read" in p for p in problems), problems)

    def test_a_module_function_parameter_change_is_refused(self):
        added = self.GEN.replace("f(x: string,", "f(x: string, z: number,")
        problems = self.run_on(added, self.HAND, inputs={})
        self.assertTrue(any(p.startswith("f:") for p in problems), problems)
        hand = self.HAND.replace("y?: number | null", "y: number | null")
        problems = self.run_on(self.GEN, hand, inputs={})
        self.assertTrue(any("f(y)" in p for p in problems), problems)

    def test_an_unreadable_signature_is_reported_not_skipped(self):
        hand = self.HAND.replace(
            "read(i: number, opts?: Opts | null): number[];", "read(i: number, opts?: Opts | null;"
        )
        problems = self.run_on(self.GEN, hand, inputs={})
        self.assertTrue(any("could not be read" in p for p in problems), problems)

    def test_no_field_glass_native_is_refused(self):
        hand = self.HAND.replace("FieldglassNative", "Renamed")
        problems = self.run_on(self.GEN, hand, inputs={})
        self.assertTrue(any("measures nothing" in p for p in problems), problems)

    def test_no_shared_module_function_is_refused(self):
        hand = self.HAND.replace("  f(x: string, y?: number | null): string;\n", "  g(): void;\n")
        problems = self.run_on(self.GEN, hand, inputs={})
        self.assertTrue(any("measures nothing" in p for p in problems), problems)

    def test_no_generated_function_is_refused(self):
        gen = self.GEN.replace("export declare function f(x: string, y?: number | undefined | null): string\n", "")
        problems = self.run_on(gen, self.HAND, inputs={})
        self.assertTrue(any("measures nothing" in p for p in problems), problems)

    def test_a_method_declared_as_a_property_is_reported(self):
        hand = self.HAND.replace(
            "  read(i: number, opts?: Opts | null): number[];", "  read: (i: number) => number[];"
        )
        problems = self.run_on(self.GEN, hand, inputs={})
        self.assertTrue(any("H.read" in p and "cannot read" in p for p in problems), problems)

    def test_no_class_method_compared_is_refused(self):
        # Every generated method is declared as a property: declared, never compared.
        hand = self.HAND.replace(
            "  read(i: number, opts?: Opts | null): number[];", "  read: (i: number) => number[];"
        ).replace("  stat(a: string, b: number | undefined): void;", "  stat: (a: string) => void;")
        problems = self.run_on(self.GEN, hand, inputs={})
        self.assertTrue(any("compared none" in p for p in problems), problems)

    def test_an_array_of_a_union_keeps_its_parentheses(self):
        self.assertEqual(chk.normalize_type("Array<A | B>"), chk.normalize_type("(A | B)[]"))
        self.assertNotEqual(chk.normalize_type("Array<A | B>"), chk.normalize_type("A | B[]"))
        gen = self.GEN.replace("Array<number>", "Array<number | string>")
        hand = self.HAND.replace("): number[];", "): number | string[];")
        problems = self.run_on(gen, hand, inputs={})
        self.assertTrue(any("returns" in p for p in problems), problems)

    def test_the_real_signatures_are_actually_compared(self):
        # Not vacuous: the real addon has dozens of methods, all parsed.
        if not chk.GENERATED.is_file():
            self.skipTest("the addon is not built in this checkout")
        gen = chk.strip_comments(chk.GENERATED.read_text(encoding="utf-8"))
        classes = chk.blocks(gen, r"export declare class (?P<name>[A-Za-z_][A-Za-z0-9_]*)\s*\{")
        sigs = chk.signatures(classes["Handle"])
        self.assertGreater(len(sigs), 40)
        self.assertNotIn(None, sigs.values())


class MirrorFields(unittest.TestCase):
    """Property 5 (#1806): the addon's copies carry every field they copy."""

    ENGINE = """
#[non_exhaustive]
pub struct Line {
    /// doc, with a comma.
    pub values: Values,
    pub stats: Stats,
    pub dimension: String,
    pub pair: Option<(u8, u8)>,
}
"""
    NAPI = """
#[napi(object)]
pub struct LineResult {
    pub values: Vec<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub dimension: String,
    pub pair: Option<Vec<u8>>,
}
"""

    def run_on(self, engine: str, napi: str, engine_only=None, napi_only=None):
        with tempfile.TemporaryDirectory() as tmp:
            e, n = Path(tmp) / "api.rs", Path(tmp) / "lib.rs"
            e.write_text(engine, encoding="utf-8")
            n.write_text(napi, encoding="utf-8")
            mirrors = {
                "LineResult": {
                    "napi_file": n,
                    "napi": "LineResult",
                    "engine": "Line",
                    "engine_file": e,
                    "engine_only": {"stats": "flattened"}
                    if engine_only is None
                    else engine_only,
                    "napi_only": {"min": "m", "max": "m"} if napi_only is None else napi_only,
                }
            }
            return chk.check_mirrors(mirrors)

    def test_a_matching_mirror_passes(self):
        self.assertEqual(self.run_on(self.ENGINE, self.NAPI), [])

    def test_a_field_added_to_the_engine_is_refused(self):
        engine = self.ENGINE.replace("pub stats", "pub added: u8,\n    pub stats")
        problems = self.run_on(engine, self.NAPI)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("Line.added", problems[0])
        self.assertIn("drops it", problems[0])

    def test_a_field_only_the_addon_has_is_refused(self):
        napi = self.NAPI.replace("pub dimension", "pub extra: u8,\n    pub dimension")
        problems = self.run_on(self.ENGINE, napi)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("LineResult.extra", problems[0])

    def test_a_stale_difference_is_refused(self):
        problems = self.run_on(self.ENGINE, self.NAPI, engine_only={"stats": "x", "dimension": "x"})
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("stale", problems[0])

    def test_a_missing_struct_does_not_pass_vacuously(self):
        problems = self.run_on("", self.NAPI)
        self.assertTrue(any("measures nothing" in p for p in problems), problems)

    def test_the_real_mirrors_agree(self):
        self.assertEqual(chk.check_mirrors(), [])

    def test_the_named_mirrors_are_present_and_every_exception_has_a_reason(self):
        named = {
            "LineResult",
            "Stats",
            "ProbeResult",
            "RenderOptions",
            "SpectralTruncation",
            "CombineOpInfo",
            "ProjectedOverlay",
            "ProjectedVectors",
        }
        self.assertTrue(named <= set(chk.MIRRORS), named - set(chk.MIRRORS))
        for name, spec in chk.MIRRORS.items():
            for side in ("engine_only", "napi_only"):
                for field, reason in spec[side].items():
                    self.assertTrue(reason.strip(), f"{name}.{field} has no reason")

    def test_a_new_stats_field_is_refused(self):
        stats = chk.MIRRORS["Stats"]
        with tempfile.TemporaryDirectory() as tmp:
            e = Path(tmp) / "api.rs"
            e.write_text(
                "pub struct Stats { pub min: Option<f64>, pub max: Option<f64>,"
                " pub valid_count: u32, pub added: u8 }",
                encoding="utf-8",
            )
            problems = chk.check_mirrors({"Stats": {**stats, "engine_file": e}})
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("Stats.added", problems[0])

    def test_the_stats_exception_goes_stale_when_line_result_gains_valid_count(self):
        stats = chk.MIRRORS["Stats"]
        with tempfile.TemporaryDirectory() as tmp:
            n = Path(tmp) / "lib.rs"
            n.write_text(
                "pub struct LineResult { pub min: Option<f64>, pub max: Option<f64>,"
                " pub valid_count: u32 }",
                encoding="utf-8",
            )
            problems = chk.check_mirrors({"Stats": {**stats, "napi_file": n}})
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("valid_count", problems[0])
        self.assertIn("stale", problems[0])

    def test_a_new_polyline_field_is_refused(self):
        spec = chk.MIRRORS["ProjectedOverlay"]
        with tempfile.TemporaryDirectory() as tmp:
            e = Path(tmp) / "overlay.rs"
            e.write_text(
                "pub struct ProjectedPolylines { pub xy: Vec<f64>,"
                " pub seg_lengths: Vec<u32>, pub added: u8 }",
                encoding="utf-8",
            )
            problems = chk.check_mirrors({"ProjectedOverlay": {**spec, "engine_file": e}})
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("ProjectedPolylines.added", problems[0])

    def test_an_equality_test_is_not_an_assignment(self):
        options = self.OPTIONS.replace("engine.height = o.height;", "engine.height == o.height;")
        problems = chk.check_engine_options(options)
        self.assertEqual(len(problems), 1, problems)

    def test_valid_count_is_named_as_not_forwarded(self):
        self.assertIn("not forwarded", chk.MIRRORS["Stats"]["engine_only"]["valid_count"])

    def test_a_side_with_no_fields_does_not_pass(self):
        problems = self.run_on("pub struct Line { }", self.NAPI, engine_only={})
        self.assertTrue(any("measures nothing" in p for p in problems), problems)

    def test_a_double_slash_in_a_string_is_not_a_comment(self):
        engine = self.ENGINE.replace(
            "pub dimension: String,",
            'pub dimension: String, #[doc = "see https://x"] pub after: u8,',
        )
        problems = self.run_on(engine, self.NAPI)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("Line.after", problems[0])

    OPTIONS = """
pub struct RenderOptions {
    pub projection: String,
    pub resampling: String,
    pub flip_y: bool,
    pub height: Option<u32>,
}
fn engine_options(o: &RenderOptions) -> E {
    let mut engine = E::new(&o.projection, &o.resampling);
    engine.flip_y = o.flip_y;
    engine.height = o.height;
    engine
}
"""

    def test_engine_options_assigning_every_field_passes(self):
        self.assertEqual(chk.check_engine_options(self.OPTIONS), [])

    def test_engine_options_missing_an_assignment_is_refused(self):
        options = self.OPTIONS.replace("    engine.height = o.height;\n", "")
        problems = chk.check_engine_options(options)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("engine.height", problems[0])

    def test_the_real_engine_options_assigns_every_field(self):
        self.assertEqual(chk.check_engine_options(), [])


class TheRepoItselfPasses(unittest.TestCase):
    def test_the_real_files_agree(self):
        if not chk.GENERATED.is_file():
            self.skipTest(
                "the addon is not built in this checkout; CI runs this after "
                "`napi build`, and the checker itself errors rather than skipping"
            )
        self.assertEqual(chk.check(), [])

    def test_there_are_no_known_divergences(self):
        # #574 deleted `MessageMeta`, whose 23 fields were the whole list. An
        # entry added back is a declaration that disagrees with the runtime.
        self.assertEqual(chk.KNOWN_NULLABLE, set())

    def test_the_only_input_objects_are_the_named_ones(self):
        # Pinned: an object added here is exempt from the every-key contract,
        # which a reviewer should see happen. The render options, and the
        # contour spacing and arrow pair the one Handle takes (#1073).
        self.assertEqual(set(chk.INPUT_OBJECTS), {"RenderOptions", "ContourSpacing", "VectorPair", "AsyncOptions"})
        for name, reason in chk.INPUT_OBJECTS.items():
            self.assertTrue(reason.strip(), f"{name} is an input with no reason")

    def test_every_ignored_name_has_a_reason(self):
        for name, reason in chk.IGNORED_GENERATED.items():
            self.assertTrue(reason.strip(), f"{name} is ignored with no reason")


if __name__ == "__main__":
    unittest.main(verbosity=2)
