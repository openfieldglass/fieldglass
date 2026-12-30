#!/usr/bin/env python3
"""Unit tests for tools/check_release_api.py.

    python3 tools/test_check_release_api.py

What is tested is *when it fails*. Each kind of break is made alone in a copy
of a small synthetic schema or `package.json`, beside additive changes that
must pass, so a rule that stopped firing is a failing test here. The last
class runs the script end to end over a scratch git repository with a tag.
The wasm crate's exports are read from small Rust sources in the shape of
the real crate's.
"""

from __future__ import annotations

import copy
import importlib.util
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "check_release_api", Path(__file__).resolve().parent / "check_release_api.py"
)
chk = importlib.util.module_from_spec(spec)
spec.loader.exec_module(chk)

SENT = ["Opts"]
ROOTS = chk.HostRoots(SENT)


def base_schema() -> dict:
    """An input type, an output type, and an enum both of them reach."""
    return {
        "$defs": {
            "Opts": {
                "type": "object",
                "properties": {
                    "index": {"type": "integer", "format": "uint32", "minimum": 0},
                    "scale": {"type": ["number", "null"], "format": "double"},
                    "mode": {"$ref": "#/$defs/Mode"},
                    "box": {
                        "type": "array",
                        "items": {"type": "number", "format": "double"},
                        "minItems": 4,
                        "maxItems": 4,
                    },
                    "ids": {
                        "type": "array",
                        "items": {"type": "integer", "format": "uint32", "minimum": 0},
                        "x-fieldglass-typed-array": "Uint32Array",
                    },
                },
                "required": ["index"],
            },
            "Out": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "mode": {"$ref": "#/$defs/Mode"},
                    "count": {"type": "integer", "format": "uint8", "minimum": 0, "maximum": 255},
                    "extra": {"type": "object", "additionalProperties": True},
                },
                "required": ["name", "mode", "count", "extra"],
                "additionalProperties": False,
            },
            "Mode": {
                "oneOf": [
                    {"type": "string", "const": "fast", "description": "Fast."},
                    {"type": "string", "const": "slow"},
                ]
            },
            "Shape": {
                "oneOf": [
                    {
                        "type": "object",
                        "properties": {"kind": {"type": "string", "const": "circle"}, "r": {"type": "number"}},
                        "required": ["kind", "r"],
                    },
                    {
                        "type": "object",
                        "properties": {"kind": {"type": "string", "const": "square"}, "side": {"type": "number"}},
                        "required": ["kind", "side"],
                    },
                ]
            },
        },
        chk.FEATURE_ROOTS: {"always": ["Opts", "Out", "Mode", "Shape"], "zarr": []},
    }


def schema_problems(edit, sent_new=SENT, old_roots=None, new_roots=None) -> list[str]:
    old = base_schema()
    new = copy.deepcopy(old)
    edit(new["$defs"], new)
    return chk.check_schema(old, new, old_roots or ROOTS, new_roots or chk.HostRoots(sent_new))


class SchemaBreaks(unittest.TestCase):
    def assertFlags(self, problems: list[str], *needles: str) -> None:
        self.assertTrue(problems, "expected a break, got none")
        for needle in needles:
            self.assertTrue(any(needle in p for p in problems), (needle, problems))

    def test_an_unchanged_schema_passes(self):
        self.assertEqual(schema_problems(lambda d, s: None), [])

    def test_a_removed_definition_fails(self):
        self.assertFlags(schema_problems(lambda d, s: d.pop("Shape")), "Shape: definition removed")

    def test_a_removed_input_property_fails(self):
        self.assertFlags(
            schema_problems(lambda d, s: d["Opts"]["properties"].pop("scale")), "Opts.scale: property removed"
        )

    def test_a_removed_output_property_fails(self):
        def edit(d, s):
            d["Out"]["properties"].pop("count")
            d["Out"]["required"].remove("count")

        self.assertFlags(schema_problems(edit), "Out.count: property removed")

    def test_a_newly_required_input_field_fails(self):
        self.assertFlags(
            schema_problems(lambda d, s: d["Opts"]["required"].append("scale")),
            "Opts.scale: newly required on an input type",
        )

    def test_a_new_required_input_field_fails(self):
        def edit(d, s):
            d["Opts"]["properties"]["fresh"] = {"type": "boolean"}
            d["Opts"]["required"].append("fresh")

        self.assertFlags(schema_problems(edit), "Opts.fresh: newly required on an input type")

    def test_an_output_field_no_longer_required_fails(self):
        self.assertFlags(
            schema_problems(lambda d, s: d["Out"]["required"].remove("count")),
            "Out.count: no longer required on an output type",
        )

    def test_a_type_dropped_from_sent_keeps_its_input_rule(self):
        # The baseline's SENT still names Opts, so the working tree's list
        # cannot take it out of the input rules.
        self.assertFlags(
            schema_problems(lambda d, s: d["Opts"]["required"].append("scale"), sent_new=["Out"]),
            "newly required on an input type",
        )

    def test_a_removed_enum_value_fails(self):
        self.assertFlags(
            schema_problems(lambda d, s: d["Mode"]["oneOf"].pop()), 'Mode: narrowed, no longer accepts the value "slow"'
        )

    def test_a_removed_enum_keyword_value_fails(self):
        def make(d, s):
            d["Mode"] = {"type": "string", "enum": ["fast", "slow"]}

        old = base_schema()
        make(old["$defs"], old)
        new = copy.deepcopy(old)
        new["$defs"]["Mode"]["enum"] = ["fast"]
        self.assertTrue(any('"slow"' in p for p in chk.check_schema(old, new, ROOTS, ROOTS)))

    def test_a_removed_variant_fails(self):
        self.assertFlags(
            schema_problems(lambda d, s: d["Shape"]["oneOf"].pop()),
            "Shape: narrowed, no variant accepts a former `object` one",
            'no longer accepts the value "square"',
        )

    def test_a_dropped_null_fails(self):
        self.assertFlags(
            schema_problems(lambda d, s: d["Opts"]["properties"]["scale"].update(type="number")),
            "Opts.scale: narrowed, no longer accepts `null`",
        )

    def test_number_to_integer_fails(self):
        self.assertFlags(
            schema_problems(lambda d, s: d["Opts"]["properties"]["scale"].update(type=["integer", "null"])),
            "Opts.scale: narrowed",
        )

    def test_a_smaller_integer_format_fails(self):
        self.assertFlags(
            schema_problems(lambda d, s: d["Opts"]["properties"]["index"].update(format="uint8")),
            "Opts.index: narrowed, range",
        )

    def test_a_tighter_bound_fails(self):
        self.assertFlags(
            schema_problems(lambda d, s: d["Out"]["properties"]["count"].update(maximum=100)), "Out.count: narrowed"
        )

    def test_double_to_float_fails(self):
        self.assertFlags(
            schema_problems(lambda d, s: d["Opts"]["properties"]["box"]["items"].update(format="float")),
            "Opts.box[]: narrowed",
        )

    def test_double_to_float_fails_within_the_same_bounds(self):
        # Same range on both sides, so only the precision rule can see it.
        old = base_schema()
        old["$defs"]["Out"]["properties"]["ratio"] = {"type": "number", "format": "double", "minimum": 0, "maximum": 1}
        new = copy.deepcopy(old)
        new["$defs"]["Out"]["properties"]["ratio"]["format"] = "float"
        self.assertEqual(
            chk.check_schema(old, new, ROOTS, ROOTS), ["Out.ratio: narrowed, `double` is now `float`"]
        )

    def test_a_shorter_tuple_fails(self):
        def edit(d, s):
            d["Opts"]["properties"]["box"].update(minItems=3, maxItems=3)

        self.assertFlags(schema_problems(edit), "Opts.box: narrowed, maxItems 4 is now 3")

    def test_a_dropped_typed_array_fails(self):
        self.assertFlags(
            schema_problems(lambda d, s: d["Opts"]["properties"]["ids"].pop("x-fieldglass-typed-array")),
            "no longer accepts a Uint32Array",
        )

    def test_a_ref_to_another_definition_fails(self):
        self.assertFlags(
            schema_problems(lambda d, s: d["Out"]["properties"]["mode"].update({"$ref": "#/$defs/Shape"})),
            "Out.mode: narrowed, no longer refers to `Mode`",
        )

    def test_additional_properties_turned_off_fails(self):
        self.assertFlags(
            schema_problems(lambda d, s: d["Out"]["properties"]["extra"].update(additionalProperties=False)),
            "Out.extra: narrowed, `additionalProperties` is now false",
        )

    def test_a_root_moved_behind_a_feature_fails(self):
        def edit(d, s):
            s[chk.FEATURE_ROOTS]["always"].remove("Shape")
            s[chk.FEATURE_ROOTS]["zarr"].append("Shape")

        self.assertFlags(schema_problems(edit), "Shape: no longer a root of the `always` build")

    def test_a_number_keyword_with_no_rule_is_an_error(self):
        for keyword, value in (("exclusiveMinimum", 0), ("multipleOf", 2), ("exclusiveMaximum", 9)):
            with self.subTest(keyword=keyword):
                with self.assertRaises(chk.CheckError):
                    schema_problems(lambda d, s: d["Out"]["properties"]["count"].update({keyword: value}))

    def test_a_fractional_value_against_an_integer_format_fails(self):
        old = base_schema()
        old["$defs"]["Out"]["properties"]["count"] = {"enum": [1.5]}
        new = base_schema()
        new["$defs"]["Out"]["properties"]["count"] = {"type": "number", "format": "uint32"}
        problems = chk.check_schema(old, new, ROOTS, ROOTS)
        self.assertTrue(any("no longer accepts the value 1.5" in p for p in problems), problems)


def window_schema() -> dict:
    """`base_schema` plus a root outside SENT that the browser host takes as
    an argument (as `WindowRequest` is), and one it returns and takes back
    (as `MessageInfo` and `PlanItem` are)."""
    s = base_schema()
    s["$defs"]["Window"] = {
        "type": "object",
        "properties": {"path": {"type": "string"}, "start": {"type": ["integer", "null"], "format": "uint64"}},
        "required": ["path"],
    }
    s["$defs"]["Info"] = {
        "type": "object",
        "properties": {"index": {"type": "integer", "format": "uint32", "minimum": 0}},
        "required": ["index"],
    }
    # `Info` is no feature root here, so only the browser host's parameter
    # and return lists give it a direction.
    s[chk.FEATURE_ROOTS]["always"] += ["Window"]
    return s


WASM = chk.HostRoots(SENT, params={"Window", "Info"}, returns={"Info", "Out"})


def window_problems(edit, old_roots=WASM, new_roots=WASM) -> list[str]:
    old = window_schema()
    new = copy.deepcopy(old)
    edit(new["$defs"])
    return chk.check_schema(old, new, old_roots, new_roots)


class HostBoundary(unittest.TestCase):
    def test_a_new_required_field_on_a_browser_argument_fails(self):
        def edit(d):
            d["Window"]["properties"]["stride"] = {"type": "integer", "format": "uint32", "minimum": 0}
            d["Window"]["required"].append("stride")

        problems = window_problems(edit)
        self.assertTrue(any("Window.stride: newly required on an input type" in p for p in problems), problems)
        # Without the wasm attribute the type is output only, and the same
        # change passes: the parameter list is what makes it input.
        self.assertEqual(window_problems(edit, ROOTS, ROOTS), [])

    def test_a_browser_argument_dropped_from_the_working_tree_keeps_its_input_rule(self):
        def edit(d):
            d["Window"]["required"].append("start")

        problems = window_problems(edit, WASM, ROOTS)
        self.assertTrue(any("Window.start: newly required" in p for p in problems), problems)

    def test_a_new_required_field_on_a_passed_back_type_fails(self):
        def edit(d):
            d["Info"]["properties"]["lead"] = {"type": ["integer", "null"], "format": "uint32"}
            d["Info"]["required"].append("lead")

        problems = window_problems(edit)
        self.assertTrue(any("Info.lead: newly required on an input type" in p for p in problems), problems)

    def test_a_field_added_in_a_release_on_a_passed_back_type_passes(self):
        # The #1552 rule: optional in the schema, marked with the release.
        def edit(d):
            d["Info"]["properties"]["lead"] = {"type": ["integer", "null"], "format": "uint32", chk.ADDED_IN: "0.6.2"}

        self.assertEqual(window_problems(edit), [])

    def test_a_passed_back_type_keeps_its_output_rule(self):
        problems = window_problems(lambda d: d["Info"]["required"].remove("index"))
        self.assertTrue(any("Info.index: no longer required on an output type" in p for p in problems), problems)

    def test_a_return_type_is_output(self):
        inputs, outputs = chk.directions(window_schema(), chk.HostRoots(SENT, returns={"Info"}), "schema")
        self.assertIn("Info", outputs)
        self.assertNotIn("Info", inputs)

    def test_a_type_the_host_names_that_is_not_a_definition_is_an_error(self):
        with self.assertRaises(chk.CheckError):
            chk.directions(window_schema(), chk.HostRoots(SENT, params={"Nowhere"}), "schema")

    def test_a_hand_written_interface_is_allowed(self):
        inputs, _ = chk.directions(window_schema(), chk.HostRoots(SENT, params={"ObjectRanges"}), "schema")
        self.assertNotIn("ObjectRanges", inputs)

    def test_a_hand_written_entry_must_still_be_declared(self):
        sources = {"lib.rs": "export interface RenderedRaster {}\nexport interface ObjectRanges {}\nexport interface AsyncOptions {}\n"}
        chk.check_hand_written(sources)
        with self.assertRaises(chk.CheckError):
            chk.check_hand_written({"lib.rs": "export interface RenderedRaster {}\n"})


class InputOnlyTypes(unittest.TestCase):
    """#1910: a type only a parameter reaches gets the input rules alone, as
    API-diff tools judge a request type. Each relaxation is pinned beside the
    same change on a type a caller gets back, which still fails."""

    def test_a_required_field_made_optional_on_an_argument_only_type_passes(self):
        # `Window` is a feature root, which alone made it output before.
        self.assertEqual(window_problems(lambda d: d["Window"]["required"].remove("path")), [])
        # The same change on the passed-back `Info` still fails.
        problems = window_problems(lambda d: d["Info"]["required"].remove("index"))
        self.assertEqual(problems, ["Info.index: no longer required on an output type"])

    def test_null_on_an_argument_only_type_passes(self):
        self.assertEqual(window_problems(lambda d: d["Window"]["properties"]["path"].update(type=["string", "null"])), [])
        problems = window_problems(lambda d: d["Info"]["properties"]["index"].update(type=["integer", "null"]))
        self.assertEqual(problems, ["Info.index: newly accepts `null` on an output type"])

    def test_an_argument_only_type_keeps_its_input_rules(self):
        def edit(d):
            d["Window"]["required"].append("start")
            d["Window"]["properties"]["path"]["type"] = "integer"

        problems = window_problems(edit)
        self.assertIn("Window.start: newly required on an input type", problems)
        self.assertIn("Window.path: narrowed, no longer accepts `string`", problems)

    def test_an_argument_that_is_also_returned_keeps_its_output_rule(self):
        roots = chk.HostRoots(SENT, params={"Window"}, returns={"Window"})
        problems = window_problems(lambda d: d["Window"]["required"].remove("path"), roots, roots)
        self.assertEqual(problems, ["Window.path: no longer required on an output type"])

    def test_an_argument_another_return_type_reaches_keeps_its_output_rule(self):
        def schema_edit(d):
            d["Out"]["properties"]["window"] = {"$ref": "#/$defs/Window"}

        old = window_schema()
        schema_edit(old["$defs"])
        new = copy.deepcopy(old)
        new["$defs"]["Window"]["required"].remove("path")
        self.assertEqual(chk.check_schema(old, new, WASM, WASM), ["Window.path: no longer required on an output type"])

    def test_a_thrown_argument_keeps_its_output_rule(self):
        roots = chk.HostRoots(SENT, params={"Window"}, thrown={"Window"})
        problems = window_problems(lambda d: d["Window"]["required"].remove("path"), roots, roots)
        self.assertEqual(problems, ["Window.path: no longer required on an output type"])

    def test_a_thrown_type_that_is_not_a_definition_is_an_error(self):
        with self.assertRaises(chk.CheckError):
            chk.directions(window_schema(), chk.HostRoots(SENT, thrown={"Nowhere"}), "schema")

    def test_a_feature_root_the_tag_did_not_take_keeps_its_output_rule(self):
        # The tag returned `Window` to no one but took it nowhere either, so
        # it was output there; naming it as a parameter now cannot drop that.
        problems = window_problems(lambda d: d["Window"]["required"].remove("path"), ROOTS, WASM)
        self.assertEqual(problems, ["Window.path: no longer required on an output type"])

    def test_the_thrown_type_is_read_off_throw(self):
        text = "fn throw(e: fieldglass::Error) -> JsValue {\n    todo!()\n}\n"
        self.assertEqual(chk.thrown_types([text, "fn other(e: fieldglass::Warning) {}"]), {"Error"})
        self.assertEqual(chk.thrown_types(["fn throw_it(e: fieldglass::Error) {}"]), set())

    def test_names_in_a_written_out_interface_are_named_where_it_is(self):
        hand = chk.hand_written(crate_sources())
        known = set(hand) | {"ColorRange"}
        self.assertEqual(chk.close_over_hand_written({"RenderedRaster"}, hand, known), {"RenderedRaster", "ColorRange"})
        # `AbortSignal` is a browser type, not one to classify.
        self.assertEqual(chk.close_over_hand_written({"AsyncOptions"}, hand, known), {"AsyncOptions"})
        nested = {"RenderedRaster": "{ ranges: ObjectRanges }", "ObjectRanges": "{ stats: Stats }"}
        self.assertEqual(
            chk.close_over_hand_written({"RenderedRaster"}, nested, set(nested) | {"Stats"}),
            {"RenderedRaster", "ObjectRanges", "Stats"},
        )

    def test_an_argument_a_returned_interface_holds_keeps_its_output_rule(self):
        # `Window` is passed as an argument and given back inside the
        # written-out `RenderedRaster`, which has no `$ref` to follow.
        sources = {LIB: r'''
#[wasm_bindgen(typescript_custom_section)]
const RENDERED: &str = "export interface RenderedRaster { width: number; window: Window }";

#[wasm_bindgen(unchecked_return_type = "RenderedRaster")]
pub fn plan(#[wasm_bindgen(unchecked_param_type = "Window")] w: JsValue) -> JsValue { todo!() }

fn throw(e: fieldglass::Out) -> JsValue { todo!() }
'''}
        schema = window_schema()
        roots = chk.host_roots(SENT, sources, schema, "schema")
        self.assertEqual((roots.params, roots.thrown), ({"Window"}, {"Out"}))
        self.assertIn("Window", roots.returns)
        _, outputs = chk.directions(schema, roots, "schema")
        self.assertIn("Window", outputs)
        new = copy.deepcopy(schema)
        new["$defs"]["Window"]["required"].remove("path")
        self.assertEqual(chk.check_schema(schema, new, roots, roots), ["Window.path: no longer required on an output type"])


    def test_a_type_an_argument_interface_holds_gets_the_input_rules(self):
        # `Window` reaches the host only inside the written-out
        # `ObjectRanges` argument: it is input, and output by no root.
        sources = {LIB: r'''
#[wasm_bindgen(typescript_custom_section)]
const RANGES: &str = "export interface ObjectRanges { size: number; window: Window }";

#[wasm_bindgen]
pub fn plan(#[wasm_bindgen(unchecked_param_type = "ObjectRanges")] r: JsValue) {}

fn throw(e: fieldglass::Out) -> JsValue { todo!() }
'''}
        schema = window_schema()
        roots = chk.host_roots(SENT, sources, schema, "schema")
        self.assertEqual(roots.params, {"ObjectRanges", "Window"})
        inputs, outputs = chk.directions(schema, roots, "schema")
        self.assertIn("Window", inputs - outputs)
        new = copy.deepcopy(schema)
        new["$defs"]["Window"]["required"].append("start")
        self.assertEqual(chk.check_schema(schema, new, roots, roots), ["Window.start: newly required on an input type"])

def real_sides():
    """The working tree's schema and roots, read as `run` reads them."""
    schema = json.loads((chk.REPO / chk.SCHEMA).read_text(encoding="utf-8"))
    sources = {
        str(p.relative_to(chk.REPO)): p.read_text(encoding="utf-8") for p in sorted((chk.REPO / chk.WASM_SRC).rglob("*.rs"))
    }
    sent = chk.parse_sent((chk.REPO / chk.API_RULES).read_text(encoding="utf-8"), "api_rules.rs")
    return schema, chk.host_roots(sent, sources, schema, "schema")


def real_problems(edit) -> list[str]:
    old, roots = real_sides()
    new = copy.deepcopy(old)
    edit(new["$defs"])
    return chk.check_schema(old, new, roots, roots)


class TheRealSchema(unittest.TestCase):
    """The #1910 acceptance cases on the real schema and wasm crate."""

    def test_the_real_directions(self):
        schema, roots = real_sides()
        self.assertEqual(roots.thrown, {"Error"})
        self.assertIn("ColorRange", roots.returns)
        inputs, outputs = chk.directions(schema, roots, "schema")
        self.assertIn("WindowRequest", inputs - outputs)
        self.assertIn("MessageInfo", inputs & outputs)
        self.assertIn("Error", outputs - inputs)

    def test_a_window_request_field_made_optional_passes_and_a_message_info_one_fails(self):
        self.assertEqual(real_problems(lambda d: d["WindowRequest"]["required"].remove("bounds")), [])
        self.assertEqual(
            real_problems(lambda d: d["MessageInfo"]["required"].remove("index")),
            ["MessageInfo.index: no longer required on an output type"],
        )

    def test_the_any_of_spelling_of_a_real_nullable_output_field_passes(self):
        def rewrite(d):
            field = d["Georef"]["properties"]["boundsLonlat"]
            types = field.pop("type")
            self.assertEqual(types, ["array", "null"])
            d["Georef"]["properties"]["boundsLonlat"] = {"anyOf": [{"type": "array", **field}, {"type": "null"}]}

        self.assertEqual(real_problems(rewrite), [])

    def test_a_returned_array_that_loses_min_items_fails(self):
        self.assertEqual(
            real_problems(lambda d: d["WindowPlan"]["properties"]["rows"].pop("minItems")),
            ["WindowPlan.rows: may now be empty on an output type, minItems 2 is now 0"],
        )
        self.assertEqual(real_problems(lambda d: d["WindowPlan"]["properties"]["rows"].update(minItems=1)), [])
        # An argument-only type's array may lose it.
        self.assertEqual(real_problems(lambda d: d["WindowRequest"]["properties"]["bounds"].pop("minItems")), [])


class NullableSpellings(unittest.TestCase):
    """#1910: `type: [X, "null"]` and `anyOf: [{type: X}, {type: "null"}]`
    are one type. The `null` alternative of a `type` list used to carry X's
    keywords and fail against the `anyOf` form."""

    SPELLED = {
        "integer": {"type": "integer", "format": "uint8", "minimum": 0, "maximum": 255},
        "array": {"type": "array", "items": {"type": "number"}, "minItems": 4, "maxItems": 4},
        "object": {"type": "object", "properties": {"a": {"type": "string"}}, "required": ["a"]},
    }

    @staticmethod
    def as_list(spec: dict) -> dict:
        return {**spec, "type": [spec["type"], "null"]}

    @staticmethod
    def as_any_of(spec: dict) -> dict:
        return {"anyOf": [spec, {"type": "null"}]}

    def problems(self, type_name: str, old_field: dict, new_field: dict) -> list[str]:
        old = base_schema()
        old["$defs"][type_name]["properties"]["field"] = old_field
        new = copy.deepcopy(old)
        new["$defs"][type_name]["properties"]["field"] = new_field
        return chk.check_schema(old, new, ROOTS, ROOTS)

    def test_either_spelling_of_a_nullable_field_passes_on_output_and_input(self):
        for kind, spec in self.SPELLED.items():
            for type_name in ("Out", "Opts"):
                with self.subTest(kind=kind, type_name=type_name):
                    self.assertEqual(self.problems(type_name, self.as_list(spec), self.as_any_of(spec)), [])
                    self.assertEqual(self.problems(type_name, self.as_any_of(spec), self.as_list(spec)), [])

    def test_an_output_field_newly_nullable_either_way_fails(self):
        for kind, spec in self.SPELLED.items():
            for spelled in (self.as_list, self.as_any_of):
                with self.subTest(kind=kind, spelled=spelled.__name__):
                    self.assertEqual(
                        self.problems("Out", spec, spelled(spec)), ["Out.field: newly accepts `null` on an output type"]
                    )

    def test_a_narrowed_type_beside_null_still_fails(self):
        spec = self.SPELLED["integer"]
        narrower = {**spec, "format": "uint8", "maximum": 100}
        problems = self.problems("Out", self.as_list(spec), self.as_any_of(narrower))
        self.assertEqual(problems, ["Out.field: narrowed, range [0, 255] is now [0, 100]"])

    def test_other_keywords_on_a_null_alternative_are_still_compared(self):
        old = {"anyOf": [{"type": "string"}, {"type": "null"}]}
        new = {"anyOf": [{"type": "string"}, {"type": "null", "pattern": "x"}]}
        self.assertEqual(self.problems("Out", old, new), ["Out.field: `null` keywords changed: ['pattern']"])


class ReturnedArrayMayBeEmpty(unittest.TestCase):
    """#1910, the #1871 rule: a returned array that drops `minItems` may come
    back empty. 2 to 1 still has an element and passes, as other widenings of
    an output type do."""

    def problems(self, edit, old_min=1, type_name="Out") -> list[str]:
        old = window_schema()
        for name in ("Out", "Opts", "Window", "Info"):
            old["$defs"][name]["properties"]["list"] = {"type": "array", "items": {"type": "string"}, "minItems": old_min}
        new = copy.deepcopy(old)
        edit(new["$defs"][type_name]["properties"]["list"])
        return chk.check_schema(old, new, WASM, WASM)

    def test_a_dropped_min_items_on_an_output_type_fails(self):
        self.assertEqual(
            self.problems(lambda f: f.pop("minItems")), ["Out.list: may now be empty on an output type, minItems 1 is now 0"]
        )

    def test_min_items_lowered_to_zero_fails(self):
        self.assertEqual(
            self.problems(lambda f: f.update(minItems=0), old_min=3),
            ["Out.list: may now be empty on an output type, minItems 3 is now 0"],
        )

    def test_a_passed_back_type_gets_the_rule(self):
        self.assertEqual(
            self.problems(lambda f: f.pop("minItems"), type_name="Info"),
            ["Info.list: may now be empty on an output type, minItems 1 is now 0"],
        )

    def test_a_nested_or_nullable_returned_array_gets_the_rule(self):
        old = base_schema()
        old["$defs"]["Out"]["properties"]["rows"] = {
            "type": ["array", "null"],
            "items": {"type": "array", "items": {"type": "number"}, "minItems": 2},
            "minItems": 1,
        }
        new = copy.deepcopy(old)
        new["$defs"]["Out"]["properties"]["rows"].pop("minItems")
        new["$defs"]["Out"]["properties"]["rows"]["items"].pop("minItems")
        self.assertEqual(
            chk.check_schema(old, new, ROOTS, ROOTS),
            [
                "Out.rows[]: may now be empty on an output type, minItems 2 is now 0",
                "Out.rows: may now be empty on an output type, minItems 1 is now 0",
            ],
        )

    def test_two_to_one_passes(self):
        self.assertEqual(self.problems(lambda f: f.update(minItems=1), old_min=2), [])

    def test_an_input_only_array_may_drop_it(self):
        for name in ("Opts", "Window"):
            with self.subTest(name=name):
                self.assertEqual(self.problems(lambda f: f.pop("minItems"), type_name=name), [])

    def test_an_array_that_never_had_it_passes(self):
        self.assertEqual(self.problems(lambda f: f.pop("minItems"), old_min=0), [])


class TypeScriptNames(unittest.TestCase):
    def test_names_are_read_off_a_type_expression(self):
        cases = {
            "Stats | null": {"Stats"},
            "PaletteOptions | null | undefined": {"PaletteOptions"},
            "Candidate[]": {"Candidate"},
            '"f32" | "f64"': set(),
            "Map<string, Uint8Array | ObjectRanges | null> | Record<string, Uint8Array | ObjectRanges | null>": {
                "ObjectRanges"
            },
            '{ lut: Uint8Array; t0: number; scale: "linear" | "log10"; range: ColorRange }': {"ColorRange"},
            "{ values: Float32Array; bounds: [number, number, number, number] }": set(),
            "{ maybe?: Georef }": {"Georef"},
        }
        for expr, names in cases.items():
            with self.subTest(expr=expr):
                self.assertEqual(chk.ts_type_names(expr), names)

    def test_attributes_are_read_from_rust_source(self):
        source = (
            '#[wasm_bindgen(unchecked_param_type = "WindowRequest")] request: JsValue,\n'
            '#[wasm_bindgen(unchecked_return_type = "{ scale: \\"linear\\"; range: ColorRange }")]\n'
            '#[wasm_bindgen(unchecked_return_type = "\\"f32\\" | \\"f64\\"")]\n'
            '#[wasm_bindgen(unchecked_param_type = "Stats | null")] stats: JsValue,\n'
        )
        self.assertEqual(chk.wasm_types([source]), ({"WindowRequest", "Stats"}, {"ColorRange"}))

    def test_an_optional_parameter_is_a_parameter(self):
        source = '#[wasm_bindgen(unchecked_optional_param_type = "MessageInfo | null")] info: JsValue,\n'
        self.assertEqual(chk.wasm_types([source]), ({"MessageInfo"}, set()))
        inputs, _ = chk.directions(
            window_schema(), chk.HostRoots(SENT, *chk.wasm_types(['unchecked_optional_param_type = "Info | null"'])),
            "schema",
        )
        self.assertIn("Info", inputs)

    def test_typescript_type_has_no_rule_and_is_an_error(self):
        with self.assertRaises(chk.CheckError):
            chk.wasm_types(['#[wasm_bindgen(typescript_type = "Thing")] pub type Thing;\n'])

    def test_the_real_wasm_crate_names_only_known_types(self):
        sources = [p.read_text(encoding="utf-8") for p in (chk.REPO / chk.WASM_SRC).rglob("*.rs")]
        params, returns = chk.wasm_types(sources)
        self.assertIn("WindowRequest", params)
        self.assertIn("MessageInfo", params & returns)
        schema = json.loads((chk.REPO / chk.SCHEMA).read_text(encoding="utf-8"))
        sent = chk.parse_sent((chk.REPO / chk.API_RULES).read_text(encoding="utf-8"), "api_rules.rs")
        inputs, outputs = chk.directions(schema, chk.HostRoots(sent, params, returns), "schema")
        self.assertIn("WindowRequest", inputs)
        self.assertIn("PlanItem", inputs & outputs)

    def test_a_class_a_twin_resolves_to_is_known_and_an_unknown_name_is_not(self):
        schema = json.loads((chk.REPO / chk.SCHEMA).read_text(encoding="utf-8"))
        returns = chk.ts_type_names("Promise<FieldHandle>") | chk.ts_type_names("Promise<DisplayFieldHandle>")
        chk.directions(schema, chk.HostRoots([], [], returns), "schema")
        with self.assertRaises(chk.CheckError) as e:
            chk.directions(schema, chk.HostRoots([], [], {"NoSuchHandle"}), "schema")
        self.assertIn("NoSuchHandle", str(e.exception))


class ReleaseType(unittest.TestCase):
    def test_the_mapping_mirrors_the_public_api_job(self):
        self.assertFalse(chk.breaks_allowed("patch", 0))
        self.assertTrue(chk.breaks_allowed("minor", 0))
        self.assertFalse(chk.breaks_allowed("patch", 1))
        self.assertFalse(chk.breaks_allowed("minor", 1))
        self.assertTrue(chk.breaks_allowed("major", 1))
        for setting, major in (("major", 0), ("", 0), ("Minor", 1)):
            with self.subTest(setting=setting, major=major):
                with self.assertRaises(chk.CheckError):
                    chk.breaks_allowed(setting, major)

    def test_the_setting_is_read_like_semver_yml_reads_it(self):
        self.assertEqual(chk.read_release_type("# a comment\n minor \n"), "minor")


def nested_schema() -> dict:
    """`base_schema` with a definition only `Out` reaches and one only `Opts`
    reaches, each through a `$ref` property, and an enum only `Out` reaches."""
    s = base_schema()
    s["$defs"]["Inner"] = {"type": "object", "properties": {"label": {"type": "string"}}, "required": ["label"]}
    s["$defs"]["Sent"] = {"type": "object", "properties": {"label": {"type": "string"}}, "required": ["label"]}
    s["$defs"]["Out"]["properties"]["inner"] = {"$ref": "#/$defs/Inner"}
    s["$defs"]["Out"]["required"].append("inner")
    s["$defs"]["Opts"]["properties"]["sent"] = {"$ref": "#/$defs/Sent"}
    s["$defs"]["Kind"] = {"type": "string", "enum": ["a", "b"]}
    s["$defs"]["Out"]["properties"]["kind"] = {"$ref": "#/$defs/Kind"}
    s["$defs"]["Out"]["required"].append("kind")
    return s


def nested_problems(edit) -> list[str]:
    old = nested_schema()
    new = copy.deepcopy(old)
    edit(new["$defs"])
    return chk.check_schema(old, new, ROOTS, ROOTS)


class OutputMayBeEmpty(unittest.TestCase):
    """Owner decision on #1871 (2026-11-19), #1894: a returned value that may
    now be `null` breaks a caller; a new enum value or variant does not.

    A required output field that becomes optional is the older rule, tested
    in `SchemaBreaks` and `HostBoundary`."""

    NULL = "newly accepts `null` on an output type"

    def assertNull(self, problems: list[str], where: str) -> None:
        self.assertIn(f"{where}: {self.NULL}", problems)

    def test_a_nullable_output_field_fails(self):
        problems = schema_problems(lambda d, s: d["Out"]["properties"]["name"].update(type=["string", "null"]))
        self.assertEqual(problems, [f"Out.name: {self.NULL}"])

    def test_a_ref_output_field_wrapped_with_null_fails(self):
        def edit(d, s):
            d["Out"]["properties"]["mode"] = {"anyOf": [{"$ref": "#/$defs/Mode"}, {"type": "null"}]}

        self.assertEqual(schema_problems(edit), [f"Out.mode: {self.NULL}"])

    def test_a_wider_branch_that_includes_null_fails(self):
        for wider in ({"type": ["object", "null"]}, {}, {"type": "null", "description": "None."}):
            with self.subTest(wider=wider):

                def edit(d, s, wider=wider):
                    d["Out"]["properties"]["mode"] = {"anyOf": [{"$ref": "#/$defs/Mode"}, wider]}

                self.assertNull(schema_problems(edit), "Out.mode")

    def test_a_null_enum_value_on_an_output_type_fails(self):
        self.assertEqual(nested_problems(lambda d: d["Kind"]["enum"].append(None)), [f"Kind: {self.NULL}"])
        self.assertNull(schema_problems(lambda d, s: d["Mode"]["oneOf"].append({"const": None})), "Mode")

    def test_a_nullable_array_item_on_an_output_type_fails(self):
        old = base_schema()
        old["$defs"]["Out"]["properties"]["list"] = {"type": "array", "items": {"type": "string"}}
        new = copy.deepcopy(old)
        new["$defs"]["Out"]["properties"]["list"]["items"]["type"] = ["string", "null"]
        self.assertEqual(chk.check_schema(old, new, ROOTS, ROOTS), [f"Out.list[]: {self.NULL}"])

    def test_null_inside_a_nested_definition_only_an_output_reaches_fails(self):
        self.assertEqual(
            nested_problems(lambda d: d["Inner"]["properties"]["label"].update(type=["string", "null"])),
            [f"Inner.label: {self.NULL}"],
        )

        # The definition itself, as an `Option` field's `anyOf` would make it.
        def wrap(d):
            d["Inner"] = {"anyOf": [d["Inner"], {"type": "null"}]}

        self.assertEqual(nested_problems(wrap), [f"Inner: {self.NULL}"])

    def test_null_on_an_input_type_passes(self):
        self.assertEqual(
            nested_problems(lambda d: d["Sent"]["properties"]["label"].update(type=["string", "null"])), []
        )
        self.assertEqual(
            schema_problems(lambda d, s: d["Opts"]["properties"]["index"].update(type=["integer", "null"])), []
        )

    def test_a_field_that_was_already_nullable_passes(self):
        old = base_schema()
        old["$defs"]["Out"]["properties"]["name"]["type"] = ["string", "null"]
        new = copy.deepcopy(old)
        new["$defs"]["Out"]["properties"]["name"] = {"anyOf": [{"type": ["string", "null"]}, {"type": "integer"}]}
        self.assertEqual(chk.check_schema(old, new, ROOTS, ROOTS), [])

    def test_a_passed_back_type_gets_the_rule(self):
        problems = window_problems(lambda d: d["Info"]["properties"]["index"].update(type=["integer", "null"]))
        self.assertEqual(problems, [f"Info.index: {self.NULL}"])

    def test_new_enum_values_and_variants_on_an_output_type_pass(self):
        def edit(d):
            d["Kind"]["enum"].append("c")
            d["Shape"]["oneOf"].append(
                {"type": "object", "properties": {"kind": {"type": "string", "const": "dot"}}, "required": ["kind"]}
            )

        self.assertEqual(nested_problems(edit), [])
        inputs, outputs = chk.directions(nested_schema(), ROOTS, "schema")
        self.assertIn("Kind", outputs - inputs)
        self.assertIn("Shape", outputs - inputs)

    def test_a_new_optional_nullable_field_marked_added_in_passes(self):
        def edit(d):
            d["Inner"]["properties"]["later"] = {"type": ["string", "null"], chk.ADDED_IN: "0.6.2"}

        self.assertEqual(nested_problems(edit), [])

    def test_openapi_nullable_has_no_rule_and_is_an_error(self):
        # schemars' draft 2020-12 settings write `type` lists and `anyOf`
        # branches; OpenAPI 3.0's `nullable` keyword is neither.
        with self.assertRaises(chk.CheckError):
            schema_problems(lambda d, s: d["Out"]["properties"]["name"].update(nullable=True))


class SchemaAdditions(unittest.TestCase):
    def test_additive_changes_pass(self):
        def edit(d, s):
            # An optional input field, a required output field, a new
            # definition and root, a new enum value, a new variant, and
            # widenings: uint8 to uint32, integer to number, a new `null`.
            d["Opts"]["properties"]["fresh"] = {"type": ["boolean", "null"]}
            d["Out"]["properties"]["added"] = {"type": "string"}
            d["Out"]["required"].append("added")
            d["New"] = {"type": "object", "properties": {}, "required": []}
            s[chk.FEATURE_ROOTS]["always"].append("New")
            d["Mode"]["oneOf"].append({"type": "string", "const": "medium"})
            d["Shape"]["oneOf"].append({"type": "object", "properties": {}, "required": []})
            d["Out"]["properties"]["count"] = {"type": "integer", "format": "uint32", "minimum": 0}
            d["Opts"]["properties"]["index"] = {"type": ["number", "null"], "format": "double"}
            d["Opts"]["properties"]["box"].pop("maxItems")

        self.assertEqual(schema_problems(edit), [])

    def test_a_root_moved_to_every_build_passes(self):
        old = base_schema()
        old[chk.FEATURE_ROOTS]["always"].remove("Shape")
        old[chk.FEATURE_ROOTS]["zarr"].append("Shape")
        self.assertEqual(chk.check_schema(old, base_schema(), ROOTS, ROOTS), [])

    def test_an_output_field_marked_added_in_may_be_optional(self):
        def edit(d, s):
            d["Out"]["properties"]["later"] = {"type": ["string", "null"], chk.ADDED_IN: "0.6.1"}

        self.assertEqual(schema_problems(edit), [])

    def test_descriptions_are_not_api(self):
        self.assertEqual(schema_problems(lambda d, s: d["Out"].update(description="Reworded.")), [])


class Directions(unittest.TestCase):
    def test_a_type_reached_from_both_sides_gets_both_rules(self):
        inputs, outputs = chk.directions(base_schema(), ROOTS, "schema")
        self.assertIn("Mode", inputs & outputs)
        self.assertNotIn("Opts", outputs)
        self.assertNotIn("Out", inputs)

    def test_a_sent_name_that_is_not_a_definition_is_an_error(self):
        with self.assertRaises(chk.CheckError):
            chk.directions(base_schema(), chk.HostRoots(["Missing"]), "schema")

    def test_sent_is_read_from_the_rust_list(self):
        text = 'x\nconst SENT: &[&str] = &[\n    "DecodeOptions",\n    // note\n    "Query",\n];\n'
        self.assertEqual(chk.parse_sent(text, "api_rules.rs"), ["DecodeOptions", "Query"])

    def test_a_missing_sent_list_is_an_error(self):
        with self.assertRaises(chk.CheckError):
            chk.parse_sent("const OTHER: &[&str] = &[];", "api_rules.rs")

    def test_an_unknown_number_format_is_an_error(self):
        def edit(d, s):
            d["Out"]["properties"]["count"]["format"] = "uint128"

        with self.assertRaises(chk.CheckError):
            schema_problems(edit)

    def test_an_unknown_array_keyword_is_an_error(self):
        def edit(d, s):
            d["Opts"]["properties"]["box"]["uniqueItems"] = True

        old = base_schema()
        edit(old["$defs"], old)
        with self.assertRaises(chk.CheckError):
            chk.check_schema(old, copy.deepcopy(old), ROOTS, ROOTS)


def base_package() -> dict:
    return {
        "name": "fieldglass",
        "contributes": {
            "languages": [
                {
                    "id": "fieldglass-grib1",
                    "aliases": ["GRIB1"],
                    "extensions": [".grb", ".grib1"],
                    "filenames": ["GRIBFILE"],
                    "filenamePatterns": ["*.grib1.*"],
                }
            ],
            "customEditors": [
                {
                    "viewType": "fieldglass.viewer",
                    "displayName": "Viewer",
                    "selector": [{"filenamePattern": "*.grb2"}, {"filenamePattern": "*.nc"}],
                },
                {"viewType": "fieldglass.viewer.tiff", "selector": [{"filenamePattern": "*.tif"}], "priority": "option"},
            ],
            "commands": [{"command": "fieldglass.openZarrStore", "title": "Open"}],
            "menus": {"explorer/context": [{"command": "fieldglass.fromMenu"}]},
            "keybindings": [
                {"command": "fieldglass.fromKey", "key": "ctrl+k"},
                {"command": "workbench.action.files.save", "key": "ctrl+s"},
            ],
            "configuration": {
                "title": "Fieldglass",
                "properties": {
                    "fieldglass.colormap": {"type": "string", "enum": ["viridis", "gray"]},
                    "fieldglass.limit": {"type": "integer"},
                },
            },
            "colors": [
                {
                    "id": "fieldglass.mapCoastlines",
                    "description": "Coastlines.",
                    "defaults": {"light": "foreground", "dark": "foreground"},
                },
                {"id": "fieldglass.mapLakes", "description": "Lakes.", "defaults": {"light": "#4f9fd8", "dark": "#4f9fd8"}},
            ],
            "walkthroughs": [
                {
                    "id": "fieldglass.gettingStarted",
                    "title": "Get Started",
                    "description": "Open a file.",
                    "steps": [
                        {
                            "id": "openSample",
                            "title": "Open the sample",
                            "description": "[Open](command:fieldglass.openSample)",
                            "media": {"svg": "media/open.svg", "altText": "The map."},
                            "completionEvents": ["onCommand:fieldglass.openSample"],
                        },
                        {"id": "export", "title": "Export", "media": {"svg": "media/export.svg", "altText": "Export."}},
                    ],
                }
            ],
        },
    }


def package_problems(edit) -> list[str]:
    old = base_package()
    new = copy.deepcopy(old)
    edit(new["contributes"])
    return chk.check_contributes(old, new)


class ContributesBreaks(unittest.TestCase):
    def assertFlags(self, problems: list[str], needle: str) -> None:
        self.assertTrue(any(needle in p for p in problems), (needle, problems))

    def test_an_unchanged_package_passes(self):
        self.assertEqual(package_problems(lambda c: None), [])

    def test_a_removed_setting_fails(self):
        self.assertFlags(
            package_problems(lambda c: c["configuration"]["properties"].pop("fieldglass.limit")),
            "setting 'fieldglass.limit' removed",
        )

    def test_a_removed_setting_in_a_list_of_sections_fails(self):
        def edit(c):
            c["configuration"] = [{"title": "A", "properties": {"fieldglass.colormap": {"type": "string"}}}]

        self.assertFlags(package_problems(edit), "setting 'fieldglass.limit' removed")

    def test_a_removed_setting_enum_value_fails(self):
        self.assertFlags(
            package_problems(lambda c: c["configuration"]["properties"]["fieldglass.colormap"].update(enum=["viridis"])),
            "enum value 'gray' removed",
        )

    def test_a_narrowed_setting_type_fails(self):
        self.assertFlags(
            package_problems(lambda c: c["configuration"]["properties"]["fieldglass.colormap"].update(type="number")),
            "setting 'fieldglass.colormap': type",
        )

    def test_a_removed_command_fails(self):
        self.assertFlags(package_problems(lambda c: c["commands"].clear()), "command id 'fieldglass.openZarrStore'")

    def test_a_removed_menu_command_fails(self):
        self.assertFlags(package_problems(lambda c: c["menus"].clear()), "command id 'fieldglass.fromMenu'")

    def test_a_removed_unbinding_keybinding_command_fails(self):
        def make(c):
            c["keybindings"].append({"command": "-fieldglass.unbound", "key": "ctrl+u"})

        old = base_package()
        make(old["contributes"])
        new = copy.deepcopy(old)
        new["contributes"]["keybindings"].pop()
        problems = chk.check_contributes(old, new)
        self.assertTrue(any("command id 'fieldglass.unbound' removed" in p for p in problems), problems)

    def test_a_removed_keybinding_command_fails(self):
        self.assertFlags(package_problems(lambda c: c["keybindings"].pop(0)), "command id 'fieldglass.fromKey'")

    def test_a_removed_custom_editor_fails(self):
        self.assertFlags(package_problems(lambda c: c["customEditors"].clear()), "viewType 'fieldglass.viewer'")

    def test_a_removed_language_fails(self):
        self.assertFlags(package_problems(lambda c: c["languages"].clear()), "language id 'fieldglass-grib1'")

    def test_a_contribution_with_no_rule_fails(self):
        self.assertFlags(package_problems(lambda c: c.update(views={})), "no rule for")


def editor(c: dict, view_type: str = "fieldglass.viewer") -> dict:
    return next(e for e in c["customEditors"] if e["viewType"] == view_type)


def language(c: dict) -> dict:
    return c["languages"][0]


def contributes_problems(old_edit, new_edit) -> list[str]:
    old = base_package()
    old_edit(old["contributes"])
    new = copy.deepcopy(old)
    new_edit(new["contributes"])
    return chk.check_contributes(old, new)


class WhatAContributionMatches(unittest.TestCase):
    """#1916: a custom editor or a language that stops matching a file."""

    def test_a_removed_filename_pattern_fails(self):
        self.assertEqual(
            package_problems(lambda c: editor(c)["selector"].pop()),
            ["custom editor 'fieldglass.viewer': filenamePattern '*.nc' removed"],
        )

    def test_a_pattern_moved_to_another_editor_fails(self):
        def edit(c):
            editor(c, "fieldglass.viewer.tiff")["selector"].append(editor(c)["selector"].pop())

        self.assertEqual(package_problems(edit), ["custom editor 'fieldglass.viewer': filenamePattern '*.nc' removed"])

    def test_an_unset_priority_lowered_to_option_fails(self):
        self.assertEqual(
            package_problems(lambda c: editor(c).update(priority="option")),
            ["custom editor 'fieldglass.viewer': priority 'default' is now 'option'"],
        )

    def test_default_lowered_to_explicit_fails(self):
        problems = contributes_problems(
            lambda c: editor(c).update(priority="default"), lambda c: editor(c).update(priority="explicit")
        )
        self.assertEqual(problems, ["custom editor 'fieldglass.viewer': priority 'default' is now 'explicit'"])

    def test_option_lowered_to_explicit_fails(self):
        self.assertEqual(
            package_problems(lambda c: editor(c, "fieldglass.viewer.tiff").update(priority="explicit")),
            ["custom editor 'fieldglass.viewer.tiff': priority 'option' is now 'explicit'"],
        )

    def test_a_text_editor_priority_lowered_in_the_object_form_fails(self):
        self.assertEqual(
            package_problems(lambda c: editor(c).update(priority={"textEditor": "option"})),
            ["custom editor 'fieldglass.viewer': priority 'default' is now 'option'"],
        )

    def test_a_lowered_diff_editor_priority_fails(self):
        # A string priority leaves diffs on `explicit`, as an object without
        # `diffEditor` does.
        problems = contributes_problems(
            lambda c: editor(c).update(priority={"textEditor": "default", "diffEditor": "option"}),
            lambda c: editor(c).update(priority="default"),
        )
        self.assertEqual(problems, ["custom editor 'fieldglass.viewer': diffEditor priority 'option' is now 'explicit'"])

    def test_explicit_raised_to_option_fails_on_the_oldest_vs_code(self):
        # VS Code 1.85 reads `explicit` and the object form as `default`.
        for old in ("explicit", {"textEditor": "option"}):
            with self.subTest(old=old):
                self.assertEqual(
                    contributes_problems(
                        lambda c: editor(c).update(priority=old), lambda c: editor(c).update(priority="option")
                    ),
                    [
                        f"custom editor 'fieldglass.viewer': priority {old!r} is now 'option', "
                        "which VS Code 1.85 reads as lowered from 'default'"
                    ],
                )

    def test_an_unknown_priority_is_an_error(self):
        for priority in ("Default", 3, {"textEditor": "default", "other": "option"}):
            with self.subTest(priority=priority), self.assertRaises(chk.CheckError):
                package_problems(lambda c: editor(c).update(priority=priority))

    def test_a_selector_entry_without_a_pattern_is_an_error(self):
        for entry in ({}, {"filenamePattern": 3}, {"filenamePattern": "*.nc", "scheme": "file"}):
            with self.subTest(entry=entry), self.assertRaises(chk.CheckError):
                package_problems(lambda c: editor(c)["selector"].append(entry))

    def test_an_editor_field_with_no_rule_fails(self):
        self.assertEqual(
            package_problems(lambda c: editor(c).update(when="false")),
            ["working tree custom editor 'fieldglass.viewer' has ['when'], which this check has no rule for; "
             "add one to tools/check_release_api.py"],
        )

    def test_a_field_with_no_rule_at_the_tag_fails(self):
        def tag(c):
            language(c).update(firstLine="^GRIB")
            editor(c).update(when="true")

        def drop(c):
            language(c).pop("firstLine")
            editor(c).pop("when")

        self.assertEqual(
            contributes_problems(tag, drop),
            [
                "baseline custom editor 'fieldglass.viewer' has ['when'], which this check has no rule for; "
                "add one to tools/check_release_api.py",
                "baseline language 'fieldglass-grib1' has ['firstLine'], which this check has no rule for; "
                "add one to tools/check_release_api.py",
            ],
        )

    def test_a_selector_that_is_not_a_list_is_an_error(self):
        # VS Code calls `selector.some`, so an object matches no file.
        with self.assertRaises(chk.CheckError):
            package_problems(lambda c: editor(c).update(selector={"filenamePattern": "*.nc"}))

    def test_language_fields_that_match_no_file_pass(self):
        def edit(c):
            language(c).update(
                configuration="./grib-language.json", icon={"light": "a.svg", "dark": "b.svg"}, mimetypes=["x/grib"]
            )

        self.assertEqual(package_problems(edit), [])

    def test_the_older_priority_reading_still_covers_the_floor(self):
        # `priorities` reads priority as VS Code 1.85 does as well, because
        # `explicit` and the object form arrived in 1.132. Once the floor is
        # 1.132 or later, that reading can go.
        engines = json.loads((chk.REPO / chk.PACKAGE).read_text(encoding="utf-8"))["engines"]["vscode"]
        major, minor = (int(part) for part in engines.lstrip("^~>=").split(".")[:2])
        self.assertLess((major, minor), (1, 132), engines)

    def test_a_removed_language_extension_fails(self):
        self.assertEqual(
            package_problems(lambda c: language(c)["extensions"].remove(".grib1")),
            ["language 'fieldglass-grib1': extension '.grib1' removed"],
        )

    def test_a_removed_language_filename_fails(self):
        self.assertEqual(
            package_problems(lambda c: language(c).pop("filenames")),
            ["language 'fieldglass-grib1': filename 'GRIBFILE' removed"],
        )

    def test_a_removed_language_filename_pattern_fails(self):
        self.assertEqual(
            package_problems(lambda c: language(c).update(filenamePatterns=[])),
            ["language 'fieldglass-grib1': filenamePattern '*.grib1.*' removed"],
        )

    def test_a_language_field_with_no_rule_fails(self):
        self.assertEqual(
            package_problems(lambda c: language(c).update(firstLine="^GRIB")),
            ["working tree language 'fieldglass-grib1' has ['firstLine'], which this check has no rule for; "
             "add one to tools/check_release_api.py"],
        )

    def test_a_language_entry_that_is_not_a_string_is_an_error(self):
        with self.assertRaises(chk.CheckError):
            package_problems(lambda c: language(c)["extensions"].append(None))

    def test_a_removed_editor_or_language_is_reported_once(self):
        def edit(c):
            c["customEditors"].pop(0)
            c["languages"].clear()

        self.assertEqual(
            package_problems(edit),
            ["language id 'fieldglass-grib1' removed", "custom editor viewType 'fieldglass.viewer' removed"],
        )

    def test_a_repeated_view_type_is_an_error(self):
        with self.assertRaises(chk.CheckError):
            package_problems(lambda c: c["customEditors"].append(copy.deepcopy(editor(c))))

    def test_a_language_split_over_two_entries_is_merged(self):
        def split(c):
            c["languages"].append({"id": "fieldglass-grib1", "extensions": [".grib1"], "filenames": ["GRIB"]})
            language(c)["extensions"].remove(".grib1")

        self.assertEqual(contributes_problems(lambda c: None, split), [])
        self.assertEqual(
            contributes_problems(split, lambda c: c["languages"].pop()),
            [
                "language 'fieldglass-grib1': extension '.grib1' removed",
                "language 'fieldglass-grib1': filename 'GRIB' removed",
            ],
        )

    def test_a_change_of_case_passes(self):
        # VS Code matches both case-insensitively (see `folded`).
        def edit(c):
            editor(c)["selector"] = [{"filenamePattern": "*.GRB2"}, {"filenamePattern": "*.Nc"}]
            language(c).update(extensions=[".GRB", ".Grib1"], filenames=["gribfile"], filenamePatterns=["*.GRIB1.*"])

        self.assertEqual(package_problems(edit), [])

    def test_additions_and_raised_priorities_pass(self):
        def edit(c):
            editor(c)["selector"].append({"filenamePattern": "*.grib2"})
            editor(c).update(priority={"textEditor": "default", "diffEditor": "option"})
            editor(c, "fieldglass.viewer.tiff").update(priority="default")
            language(c)["extensions"].append(".grb1")
            language(c)["filenames"].append("GRIBFILE2")
            language(c)["filenamePatterns"].append("*.grb.*")

        self.assertEqual(package_problems(edit), [])

    def test_an_object_without_text_editor_keeps_the_editor_on_default(self):
        self.assertEqual(package_problems(lambda c: editor(c).update(priority={"diffEditor": "default"})), [])

    def test_explicit_raised_to_option_in_the_object_form_passes(self):
        # Both read as `default` on VS Code 1.85, so neither reading lowers it.
        problems = contributes_problems(
            lambda c: editor(c).update(priority={"textEditor": "explicit", "diffEditor": "explicit"}),
            lambda c: editor(c).update(priority={"textEditor": "option", "diffEditor": "option"}),
        )
        self.assertEqual(problems, [])

    def test_builtin_is_default_for_an_extension_that_is_not_built_in(self):
        self.assertEqual(package_problems(lambda c: editor(c).update(priority="builtin")), [])
        self.assertEqual(
            package_problems(lambda c: editor(c).update(priority={"textEditor": "builtin", "diffEditor": "default"})),
            [],
        )


def walkthrough(c: dict) -> dict:
    return c["walkthroughs"][0]


class ColorsAndWalkthroughs(unittest.TestCase):
    """#2617: a theme names a color by id, and a command opens a walkthrough or step by id."""

    def test_a_removed_color_fails(self):
        self.assertEqual(
            package_problems(lambda c: c["colors"].pop(1)),
            ["color id 'fieldglass.mapLakes' removed"],
        )

    def test_a_color_id_compares_case_sensitively(self):
        # VS Code keys colors by exact string (`colorsById`, colorUtils.ts).
        self.assertEqual(
            package_problems(lambda c: c["colors"][1].update(id="fieldglass.maplakes")),
            ["color id 'fieldglass.mapLakes' removed"],
        )

    def test_a_removed_walkthrough_fails(self):
        self.assertEqual(
            package_problems(lambda c: c["walkthroughs"].clear()),
            ["walkthrough id 'fieldglass.gettingStarted' removed"],
        )

    def test_a_removed_step_fails(self):
        self.assertEqual(
            package_problems(lambda c: walkthrough(c)["steps"].pop(0)),
            ["walkthrough 'fieldglass.gettingStarted': step id 'openSample' removed"],
        )

    def test_a_step_id_compares_case_sensitively(self):
        self.assertEqual(
            package_problems(lambda c: walkthrough(c)["steps"][1].update(id="Export")),
            ["walkthrough 'fieldglass.gettingStarted': step id 'export' removed"],
        )

    def test_a_step_moved_to_another_walkthrough_fails(self):
        def edit(c):
            c["walkthroughs"].append({"id": "fieldglass.more", "title": "More", "steps": [walkthrough(c)["steps"].pop()]})

        self.assertEqual(package_problems(edit), ["walkthrough 'fieldglass.gettingStarted': step id 'export' removed"])

    def test_changed_defaults_titles_descriptions_and_media_pass(self):
        def edit(c):
            c["colors"][0]["defaults"] = {"light": "#000000", "dark": "#ffffff", "highContrast": "contrastBorder"}
            c["colors"][0]["description"] = "Shores."
            walk = walkthrough(c)
            walk.update(title="Start here", description="Another.", icon="media/icon.png", featuredFor=["*.nc"])
            step = walk["steps"][0]
            step.update(title="Open it", description="Elsewhere.", completionEvents=[])
            step["media"] = {"image": "media/open.png", "altText": "A picture."}
            walk["steps"].reverse()

        self.assertEqual(package_problems(edit), [])

    def test_additions_pass(self):
        def edit(c):
            c["colors"].append({"id": "fieldglass.mapRivers", "description": "Rivers.", "defaults": {}})
            walkthrough(c)["steps"].append({"id": "probe", "title": "Probe", "media": {}})
            c["walkthroughs"].append({"id": "fieldglass.zarr", "title": "Zarr", "steps": []})

        self.assertEqual(package_problems(edit), [])

    def test_a_color_field_with_no_rule_fails(self):
        self.assertEqual(
            package_problems(lambda c: c["colors"][0].update(when="true")),
            [
                "working tree color 'fieldglass.mapCoastlines' has ['when'], which this check has no rule for; "
                "add one to tools/check_release_api.py"
            ],
        )

    def test_a_walkthrough_field_with_no_rule_fails(self):
        problems = package_problems(lambda c: walkthrough(c).update(when="fieldglass.ready"))
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("working tree walkthrough 'fieldglass.gettingStarted' has ['when']", problems[0])

    def test_a_step_field_with_no_rule_fails(self):
        problems = package_problems(lambda c: walkthrough(c)["steps"][0].update(when="false"))
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("walkthrough 'fieldglass.gettingStarted' step 'openSample' has ['when']", problems[0])

    def test_a_field_with_no_rule_on_the_baseline_fails(self):
        problems = contributes_problems(lambda c: c["colors"][0].update(extra=1), lambda c: None)
        self.assertTrue(any(p.startswith("baseline color 'fieldglass.mapCoastlines' has ['extra']") for p in problems), problems)

    def test_a_walkthrough_twice_is_an_error(self):
        with self.assertRaises(chk.CheckError):
            package_problems(lambda c: c["walkthroughs"].append(copy.deepcopy(walkthrough(c))))

    def test_steps_that_are_not_a_list_are_an_error(self):
        with self.assertRaises(chk.CheckError):
            package_problems(lambda c: walkthrough(c).update(steps={}))

    def test_a_step_without_an_id_is_an_error(self):
        with self.assertRaises(chk.CheckError):
            package_problems(lambda c: walkthrough(c)["steps"].append({"title": "No id"}))

    def test_a_step_id_twice_is_an_error(self):
        # VS Code throws on the second and registers no step after it.
        for side in ("old", "new"):
            with self.subTest(side=side):
                twice = lambda c: walkthrough(c)["steps"].append(copy.deepcopy(walkthrough(c)["steps"][0]))
                none = lambda c: None
                with self.assertRaises(chk.CheckError):
                    contributes_problems(twice, none) if side == "old" else package_problems(twice)

    def test_colors_or_walkthroughs_as_one_object_are_an_error(self):
        # VS Code registers nothing from either unless it is a list.
        for key in ("colors", "walkthroughs"):
            for side in ("old", "new"):
                with self.subTest(key=key, side=side):
                    one = lambda c, key=key: c.update({key: c[key][0]})
                    with self.assertRaisesRegex(chk.CheckError, f"`{key}` is not a list"):
                        contributes_problems(one, lambda c: None) if side == "old" else package_problems(one)

    def test_a_color_without_an_id_is_an_error(self):
        with self.assertRaises(chk.CheckError):
            package_problems(lambda c: c["colors"].append({"description": "No id"}))


class TheRealPackage(unittest.TestCase):
    def test_the_extension_package_against_itself_reports_nothing(self):
        package = json.loads((chk.REPO / chk.PACKAGE).read_text(encoding="utf-8"))
        self.assertEqual(chk.check_contributes(package, copy.deepcopy(package)), [])

    def test_the_extension_package_has_colors_and_a_walkthrough(self):
        # Keeps the rule above tied to what ships: if these keys go, so can it.
        contributes = json.loads((chk.REPO / chk.PACKAGE).read_text(encoding="utf-8"))["contributes"]
        self.assertTrue(contributes["colors"] and contributes["walkthroughs"][0]["steps"])


class ContributesAdditions(unittest.TestCase):
    def test_additions_pass(self):
        def edit(c):
            c["languages"].append({"id": "fieldglass-zarr"})
            c["customEditors"].append({"viewType": "fieldglass.viewer.any"})
            c["commands"].append({"command": "fieldglass.new", "title": "New"})
            c["configuration"]["properties"]["fieldglass.new"] = {"type": "boolean"}
            c["configuration"]["properties"]["fieldglass.colormap"]["enum"].append("magma")
            c["configuration"]["properties"]["fieldglass.limit"]["type"] = ["number", "null"]

        self.assertEqual(package_problems(edit), [])

    def test_a_menu_command_moved_to_commands_passes(self):
        def edit(c):
            c["menus"].clear()
            c["commands"].append({"command": "fieldglass.fromMenu", "title": "Moved"})

        self.assertEqual(package_problems(edit), [])

    def test_a_builtin_command_in_a_keybinding_is_not_ours_to_keep(self):
        self.assertEqual(package_problems(lambda c: c["keybindings"].pop(1)), [])

    def test_no_configuration_on_either_side_passes(self):
        old = base_package()
        old["contributes"].pop("configuration")
        self.assertEqual(chk.check_contributes(old, copy.deepcopy(old)), [])


LIB = f"{chk.WASM_SRC}/lib.rs"

# A small wasm crate in the shape of the real one: a class with methods, a
# class renamed with `js_name`, free functions, an `extern` block, a test
# module, a helper impl that is not exported, and a feature-gated module.
BASE_LIB = r'''
//! The crate.
use wasm_bindgen::prelude::*;

#[cfg(feature = "zarr")]
mod zarr;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch, js_namespace = Object, js_name = "keys")]
    fn keys(value: &JsValue) -> Result<JsValue, JsValue>;
}

#[wasm_bindgen(typescript_custom_section)]
const RENDERED: &str = r#"
/** A painted raster. */
export interface RenderedRaster {
  rgba: Uint8Array;
  width: number;
  range: ColorRange;
}
"#;

#[wasm_bindgen(typescript_custom_section)]
const OPTIONS: &str = r#"
export interface AsyncOptions {
  /** Aborts the call. */
  signal?: AbortSignal | null;
}
"#;

#[wasm_bindgen]
#[derive(Debug)]
pub struct Handle {
    session: Option<u32>,
}

impl Handle {
    pub fn helper(&self) -> u32 { 1 }
}

/// Opens bytes. A `{` in a comment and "}" in a string are not braces.
#[wasm_bindgen]
pub fn open(#[wasm_bindgen(unchecked_param_type = "Uint8Array")] bytes: JsValue) -> Result<Handle, JsValue> {
    let _ = "}";
    todo!()
}

#[wasm_bindgen(js_name = combineOps, unchecked_return_type = "CombineOpInfo[]")]
pub fn combine_ops() -> Result<JsValue, JsValue> { todo!() }

#[wasm_bindgen]
impl Handle {
    pub fn count(&self) -> Result<u32, JsValue> { todo!() }

    #[wasm_bindgen(unchecked_return_type = "MessageInfo")]
    pub fn message(&self, index: u32) -> Result<JsValue, JsValue> { todo!() }

    pub fn decode(
        &self,
        index: u32,
        #[wasm_bindgen(unchecked_optional_param_type = "DecodeOptions | null")] options: JsValue,
    ) -> Result<WasmField, JsValue> { todo!() }

    #[wasm_bindgen(unchecked_return_type = "Isoline[]")]
    pub fn contours(
        &self,
        field: &WasmField,
        #[wasm_bindgen(unchecked_param_type = "Float64Array")] levels: JsValue,
        #[wasm_bindgen(unchecked_optional_param_type = "ContourOptions | null")] options: JsValue,
    ) -> Result<JsValue, JsValue> { todo!() }

    #[wasm_bindgen(js_name = render, unchecked_return_type = "RenderedRaster")]
    pub fn render(
        &self,
        field: &WasmField,
        #[wasm_bindgen(js_name = "flipY")] flip_y: bool,
    ) -> Result<JsValue, JsValue> { todo!() }

    #[wasm_bindgen(unchecked_return_type = "{ lut: Uint8Array; scale: \"linear\" | \"log10\"; range: ColorRange }")]
    pub fn palette(&self, field: &WasmField) -> Result<JsValue, JsValue> { todo!() }

    pub fn find(&self, name: &str, limit: Option<u32>) -> Result<Option<u32>, JsValue> { todo!() }

    pub(crate) fn share(&self) -> Self { todo!() }

    fn session(&self) -> u32 { 0 }
}

#[wasm_bindgen(js_name = FieldHandle)]
pub struct WasmField {
    values: Vec<f64>,
}

#[wasm_bindgen(js_class = FieldHandle)]
impl WasmField {
    #[wasm_bindgen(unchecked_return_type = "\"f32\" | \"f64\"")]
    pub fn dtype(&self) -> Result<String, JsValue> { todo!() }

    pub fn ni(&self) -> u32 { 0 }

    #[wasm_bindgen(unchecked_return_type = "string | null")]
    pub fn units(&self) -> Result<JsValue, JsValue> { todo!() }
}

#[cfg(test)]
mod tests {
    #[wasm_bindgen]
    pub fn only_in_tests() {}
}
'''

BASE_ZARR = r'''
use wasm_bindgen::prelude::*;

#[wasm_bindgen(typescript_custom_section)]
const OBJECT_RANGES: &str = r#"
export interface ObjectRanges {
  size: number;
  ranges: { offset: number; bytes: Uint8Array }[];
}
"#;

#[wasm_bindgen(js_name = openStore)]
pub fn open_store(
    #[wasm_bindgen(unchecked_param_type = "Map<string, Uint8Array | ObjectRanges | null>")] objects: JsValue,
    #[wasm_bindgen(js_name = "rootName")] root_name: Option<String>,
) -> Result<Handle, JsValue> { todo!() }
'''

ZARR = f"{chk.WASM_SRC}/zarr.rs"


def crate_sources(lib: str = BASE_LIB, zarr: str = BASE_ZARR) -> dict[str, str]:
    return {LIB: lib, ZARR: zarr}


def export_problems(old_lib: str = BASE_LIB, new_lib: str = BASE_LIB, old_zarr: str = BASE_ZARR,
                    new_zarr: str = BASE_ZARR) -> list[str]:
    return chk.check_exports(chk.Crate(crate_sources(old_lib, old_zarr)), chk.Crate(crate_sources(new_lib, new_zarr)))


def edited(old: str, new: str, text: str = BASE_LIB) -> str:
    """`text` with one span replaced, which must be there exactly once."""
    assert text.count(old) == 1, old
    return text.replace(old, new)


class ExportsAreRead(unittest.TestCase):
    """What `Crate` reads off the source, as the `.d.ts` would declare it."""

    def setUp(self):
        self.crate = chk.Crate(crate_sources())

    def signature(self, key: str) -> str:
        e = self.crate.exports[key]
        args = ", ".join(f"{p.name}{'?' if p.optional else ''}: {p.ts}" for p in e.params)
        return f"({args}) -> {e.returns}"

    def test_every_export_and_nothing_else(self):
        self.assertEqual(
            sorted(self.crate.exports),
            [
                "FieldHandle", "FieldHandle.dtype", "FieldHandle.ni", "FieldHandle.units", "Handle",
                "Handle.contours", "Handle.count", "Handle.decode", "Handle.find", "Handle.message",
                "Handle.palette", "Handle.render", "combineOps", "open", "openStore",
            ],
        )

    def test_signatures(self):
        cases = {
            "open": "(bytes: Uint8Array) -> Handle",
            "combineOps": "() -> CombineOpInfo[]",
            "Handle.count": "() -> number",
            "Handle.decode": "(index: number, options?: DecodeOptions | null) -> FieldHandle",
            "Handle.contours": "(field: FieldHandle, levels: Float64Array, options?: ContourOptions | null) -> Isoline[]",
            "Handle.render": "(field: FieldHandle, flipY: boolean) -> RenderedRaster",
            "Handle.find": "(name: string, limit?: number | null) -> number | undefined",
            "FieldHandle.dtype": '() -> "f32" | "f64"',
            "openStore": "(objects: Map<string, Uint8Array | ObjectRanges | null>, rootName?: string | null) -> Handle",
        }
        for key, expected in cases.items():
            with self.subTest(key=key):
                self.assertEqual(self.signature(key), expected)

    def test_a_feature_module_carries_its_cfg(self):
        self.assertEqual(self.crate.exports["openStore"].cfg, {'feature="zarr"'})
        self.assertEqual(self.crate.exports["open"].cfg, set())

    def test_a_nested_module_carries_its_parents_cfg(self):
        zarr = BASE_ZARR + "\nmod inner;\n"
        inner = '#[wasm_bindgen(js_name = innerThing)]\npub fn inner_thing() -> () {}\n'
        crate = chk.Crate({**crate_sources(zarr=zarr), f"{chk.WASM_SRC}/zarr/inner.rs": inner})
        self.assertEqual(crate.exports["innerThing"].cfg, {'feature="zarr"'})
        self.assertEqual(crate.exports["innerThing"].returns, "void")

    def test_a_slice_argument_also_takes_a_plain_array(self):
        # wasm-bindgen 0.2.130 `adapter2ts`: `| number[]` in argument position,
        # `bigint[]` for 64-bit elements, none for `&mut` or a return.
        lib = edited(
            "pub fn count(&self) -> Result<u32, JsValue>",
            "pub fn count(&self, a: &[f64], b: Vec<u8>, c: &mut [f32], d: &[u64], e: Option<Vec<f64>>) -> Vec<f64>",
        )
        self.assertEqual(
            self.signature_of(lib, "Handle.count"),
            "(a: Float64Array | number[], b: Uint8Array | number[], c: Float32Array, d: BigUint64Array | bigint[], "
            "e?: Float64Array | number[] | null) -> Float64Array",
        )

    def signature_of(self, lib: str, key: str, bindgen: tuple[int, ...] = (0, 2, 130)) -> str:
        self.crate = chk.Crate(crate_sources(lib), bindgen)
        return self.signature(key)

    def test_wasm_bindgen_0_2_129_writes_the_typed_array_alone(self):
        lib = edited("pub fn count(&self) -> Result<u32, JsValue>", "pub fn count(&self, a: &[f64]) -> u32")
        self.assertEqual(self.signature_of(lib, "Handle.count", (0, 2, 129)), "(a: Float64Array) -> number")
        self.assertEqual(self.signature_of(lib, "Handle.count", (0, 2, 130)), "(a: Float64Array | number[]) -> number")

    def test_the_wasm_bindgen_version_is_read_from_the_lockfile(self):
        lock = '[[package]]\nname = "wasm-bindgen"\nversion = "0.2.129"\n\n[[package]]\nname = "x"\nversion = "1.0.0"\n'
        self.assertEqual(chk.bindgen_version(lock, "Cargo.lock"), (0, 2, 129))
        for bad in ("", lock + '\n[[package]]\nname = "wasm-bindgen"\nversion = "0.2.130"\n', "not = [toml"):
            with self.subTest(bad=bad), self.assertRaises(chk.CheckError):
                chk.bindgen_version(bad, "Cargo.lock")
        real = (chk.REPO / chk.LOCKFILE).read_text(encoding="utf-8")
        self.assertGreaterEqual(chk.bindgen_version(real, chk.LOCKFILE), (0, 2, 129))

    def test_an_option_before_a_required_argument_is_not_optional(self):
        lib = edited("limit: Option<u32>)", "limit: Option<u32>, depth: u32)")
        crate = chk.Crate(crate_sources(lib))
        limit = crate.exports["Handle.find"].params[1]
        self.assertFalse(limit.optional)
        self.assertEqual(limit.ts, "number | null | undefined")

    def test_an_override_ends_the_optional_run(self):
        # `typescript_signature`: an `unchecked_*_type` argument stops the `?`
        # on every `Option` before it, even an optional one.
        lib = edited(
            "limit: Option<u32>)",
            'limit: Option<u32>, #[wasm_bindgen(unchecked_optional_param_type = "X")] x: JsValue)',
        )
        params = chk.Crate(crate_sources(lib)).exports["Handle.find"].params
        self.assertEqual([p.optional for p in params], [False, False, True])

    def test_the_real_crate_is_read(self):
        sources = {
            str(p.relative_to(chk.REPO)): p.read_text(encoding="utf-8")
            for p in sorted((chk.REPO / chk.WASM_SRC).rglob("*.rs"))
        }
        crate = chk.Crate(sources)
        for key in ("open", "Handle.contours", "Handle.decode", "FieldHandle.values", "openStore", "glslSnippet"):
            self.assertIn(key, crate.exports)
        self.assertEqual([p.optional for p in crate.exports["openStore"].params], [False, True])
        self.assertEqual(crate.exports["Handle.coordinateChunks"].cfg, {'feature="zarr"'})
        self.assertNotIn("Handle.share", crate.exports)
        self.assertEqual(sorted(chk.hand_written(sources)), sorted(chk.HAND_WRITTEN))
        # Every written-out interface parses, so a new one this script cannot
        # read fails now rather than once it is at a tag.
        for name, body in chk.hand_written(sources).items():
            chk.ts_parse(body, name)
        # Every signature parses as TypeScript.
        for export in crate.exports.values():
            for text in [p.ts for p in export.params] + ([export.returns] if export.kind != "class" else []):
                chk.ts_parse(text, export.where)


class ExportBreaks(unittest.TestCase):
    """#1914: each break of a function, class or method, made alone."""

    def assertOnly(self, problems: list[str], expected: str) -> None:
        self.assertEqual(problems, [expected])

    def test_an_unchanged_crate_passes(self):
        self.assertEqual(export_problems(), [])

    def test_a_removed_method_fails(self):
        lib = edited('#[wasm_bindgen(unchecked_return_type = "Isoline[]")]\n    pub fn contours', "fn contours")
        problems = export_problems(new_lib=lib)
        self.assertEqual(len(problems), 1, problems)
        self.assertTrue(
            problems[0].startswith(f"method `Handle.contours` removed or renamed (the tag exports it from {LIB}:"),
            problems,
        )

    def test_a_method_made_private_fails(self):
        lib = edited("pub fn count(", "pub(crate) fn count(")
        self.assertEqual(len(export_problems(new_lib=lib)), 1)
        self.assertIn("method `Handle.count` removed", export_problems(new_lib=lib)[0])

    def test_a_renamed_export_fails(self):
        lib = edited("#[wasm_bindgen]\npub fn open(", "#[wasm_bindgen(js_name = openBytes)]\npub fn open(")
        problems = export_problems(new_lib=lib)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("function `open` removed or renamed", problems[0])

    def test_a_renamed_class_fails_with_its_methods(self):
        lib = BASE_LIB.replace("FieldHandle", "Field")
        problems = export_problems(new_lib=lib)
        self.assertIn("class `FieldHandle` removed", problems[0])
        self.assertTrue(any("method `FieldHandle.ni` removed" in p for p in problems), problems)

    def test_a_new_required_argument_fails(self):
        lib = edited(
            "bytes: JsValue) -> Result<Handle",
            "bytes: JsValue, strict: bool) -> Result<Handle",
        )
        self.assertOnly(export_problems(new_lib=lib), "function `open` argument 2 (`strict`): a new required argument")

    def test_a_new_argument_before_an_optional_one_fails(self):
        lib = edited("index: u32,\n        #[wasm_bindgen(unchecked_optional_param_type = \"DecodeOptions",
                     "index: u32,\n        band: u32,\n        #[wasm_bindgen(unchecked_optional_param_type = \"DecodeOptions")
        problems = export_problems(new_lib=lib)
        self.assertIn("method `Handle.decode` argument 2 (`options`): optional argument made required", problems)

    def test_an_optional_argument_made_required_fails(self):
        lib = edited('unchecked_optional_param_type = "ContourOptions | null"', 'unchecked_param_type = "ContourOptions | null"')
        self.assertOnly(
            export_problems(new_lib=lib), "method `Handle.contours` argument 3 (`options`): optional argument made required"
        )

    def test_an_option_argument_followed_by_a_required_one_fails(self):
        lib = edited("limit: Option<u32>)", "limit: Option<u32>, depth: u32)")
        problems = export_problems(new_lib=lib)
        self.assertIn("method `Handle.find` argument 2 (`limit`): optional argument made required", problems)
        self.assertIn("method `Handle.find` argument 3 (`depth`): a new required argument", problems)

    def test_a_removed_argument_fails(self):
        lib = edited(
            '        #[wasm_bindgen(unchecked_optional_param_type = "ContourOptions | null")] options: JsValue,\n', ""
        )
        self.assertOnly(export_problems(new_lib=lib), "method `Handle.contours` argument 3 (`options`) removed")

    def test_a_narrowed_argument_type_fails(self):
        lib = edited('"DecodeOptions | null"', '"DecodeOptions"')
        self.assertOnly(
            export_problems(new_lib=lib),
            "method `Handle.decode` argument 2 (`options`): narrowed, no longer accepts `null` "
            "(was `DecodeOptions | null`, now `DecodeOptions`)",
        )

    def test_an_argument_of_another_type_fails(self):
        # The v0.6.2 to 0.7.0 change: `flipY: boolean` became an `Orientation`.
        lib = edited('#[wasm_bindgen(js_name = "flipY")] flip_y: bool',
                     '#[wasm_bindgen(unchecked_param_type = "Orientation | null | undefined")] orientation: JsValue')
        self.assertOnly(
            export_problems(new_lib=lib),
            "method `Handle.render` argument 2 (`flipY`): narrowed, no longer accepts `boolean` "
            "(was `boolean`, now `Orientation | null | undefined`)",
        )

    def test_a_rust_argument_type_narrowed_fails(self):
        lib = edited("pub fn message(&self, index: u32)", "pub fn message(&self, index: &str)")
        self.assertIn("narrowed, no longer accepts `number`", export_problems(new_lib=lib)[0])

    def test_a_class_argument_of_another_class_fails(self):
        lib = edited("pub fn palette(&self, field: &WasmField)", "pub fn palette(&self, field: &Handle)")
        self.assertIn("no longer accepts `FieldHandle`", export_problems(new_lib=lib)[0])

    def test_a_return_that_may_be_null_fails(self):
        lib = edited('unchecked_return_type = "MessageInfo")', 'unchecked_return_type = "MessageInfo | null")')
        self.assertOnly(
            export_problems(new_lib=lib),
            "method `Handle.message` return: may now be empty, gained `null` (was `MessageInfo`, now `MessageInfo | null`)",
        )

    def test_a_rust_return_made_an_option_fails(self):
        lib = edited("pub fn count(&self) -> Result<u32, JsValue>", "pub fn count(&self) -> Result<Option<u32>, JsValue>")
        self.assertOnly(
            export_problems(new_lib=lib),
            "method `Handle.count` return: may now be empty, gained `undefined` (was `number`, now `number | undefined`)",
        )

    def test_a_return_made_void_or_any_fails(self):
        for ret in ("()", "JsValue"):
            with self.subTest(ret=ret):
                lib = edited("pub fn count(&self) -> Result<u32, JsValue>", f"pub fn count(&self) -> Result<{ret}, JsValue>")
                problems = export_problems(new_lib=lib)
                self.assertTrue(any("may now be empty" in p for p in problems), problems)

    def test_a_return_of_another_type_beside_null_fails(self):
        # `null` is not a kept member: `Probe | null` to `Foo | null` is another type.
        old = edited('unchecked_return_type = "MessageInfo")', 'unchecked_return_type = "Probe | null")')
        new = edited('unchecked_return_type = "MessageInfo")', 'unchecked_return_type = "Foo | null")')
        self.assertEqual(
            export_problems(old, new), ["method `Handle.message` return: changed type, was `Probe | null`, now `Foo | null`"]
        )
        lib = edited("-> Result<Option<u32>, JsValue>", "-> Result<Option<String>, JsValue>")
        self.assertEqual(
            export_problems(new_lib=lib),
            ["method `Handle.find` return: changed type, was `number | undefined`, now `string | undefined`"],
        )

    def test_a_void_return_that_gives_a_value_passes(self):
        # #2305 turned `attachGrid` from `void` to `GridAttachment`.
        old = edited("pub fn count(&self) -> Result<u32, JsValue>", "pub fn count(&self) -> Result<(), JsValue>")
        self.assertEqual(export_problems(old, BASE_LIB), [])
        old = edited('unchecked_return_type = "MessageInfo")', 'unchecked_return_type = "Promise<void>")')
        new = edited('unchecked_return_type = "MessageInfo")', 'unchecked_return_type = "Promise<MessageInfo>")')
        self.assertEqual(export_problems(old, new), [])

    def test_a_slice_argument_that_no_longer_takes_a_plain_array_fails(self):
        old = edited('#[wasm_bindgen(unchecked_param_type = "Float64Array")] levels: JsValue', "levels: &[f64]")
        self.assertEqual(
            export_problems(old, BASE_LIB),
            ["method `Handle.contours` argument 2 (`levels`): narrowed, no longer accepts `number[]` "
             "(was `Float64Array | number[]`, now `Float64Array`)"],
        )

    def test_a_return_of_another_type_fails(self):
        lib = edited('unchecked_return_type = "Isoline[]"', 'unchecked_return_type = "LonLatIsoline[]"')
        self.assertOnly(
            export_problems(new_lib=lib),
            "method `Handle.contours` return[]: changed type, was `Isoline`, now `LonLatIsoline`",
        )

    def test_a_field_of_a_returned_object_removed_or_made_optional_fails(self):
        removed = edited('{ lut: Uint8Array; scale:', '{ scale:')
        self.assertOnly(export_problems(new_lib=removed), "method `Handle.palette` return.lut: field removed")
        optional = edited('{ lut: Uint8Array;', '{ lut?: Uint8Array;')
        self.assertOnly(
            export_problems(new_lib=optional), "method `Handle.palette` return.lut: no longer required on an output type"
        )

    def test_a_promise_that_may_resolve_to_null_fails(self):
        old = edited('unchecked_return_type = "MessageInfo")', 'unchecked_return_type = "Promise<MessageInfo>")')
        new = edited('unchecked_return_type = "MessageInfo")', 'unchecked_return_type = "Promise<MessageInfo | null>")')
        self.assertOnly(
            export_problems(old, new),
            "method `Handle.message` return<0>: may now be empty, gained `null` (was `MessageInfo`, now `MessageInfo | null`)",
        )

    def test_an_export_moved_behind_a_feature_fails(self):
        lib = edited("#[wasm_bindgen]\npub fn open(", '#[cfg(feature = "full")]\n#[wasm_bindgen]\npub fn open(')
        self.assertOnly(export_problems(new_lib=lib), 'function `open` is now behind cfg(feature="full"), which it was not')

    def test_a_function_that_became_a_class_fails(self):
        old = BASE_LIB + "\n#[wasm_bindgen(js_name = Field)]\npub fn field() {}\n"
        new = BASE_LIB + "\n#[wasm_bindgen(js_name = Field)]\npub struct Other {}\n"
        self.assertEqual(export_problems(old, new), ["function `Field` is now a class"])

    def test_a_generic_that_lost_an_argument_fails(self):
        old = edited("index: u32)", '#[wasm_bindgen(unchecked_param_type = "Record<string, number>")] index: JsValue)')
        new = edited("index: u32)", '#[wasm_bindgen(unchecked_param_type = "Record<string>")] index: JsValue)')
        self.assertEqual(
            export_problems(old, new),
            ["method `Handle.message` argument 1 (`index`): `Record<string, number>` is now `Record<string>`"],
        )

    def test_a_method_made_static_fails(self):
        lib = edited("pub fn count(&self)", "pub fn count()")
        self.assertOnly(export_problems(new_lib=lib), "method `Handle.count` is now static")

    def test_an_export_out_of_a_feature_module_passes(self):
        # `openStore` moved from the `zarr` build to every build.
        lib = BASE_LIB + BASE_ZARR.split("use wasm_bindgen::prelude::*;")[1]
        self.assertEqual(export_problems(new_lib=lib.replace('#[cfg(feature = "zarr")]\nmod zarr;', ""), new_zarr=""), [])


class ExportAdditions(unittest.TestCase):
    def test_additions_and_widenings_pass(self):
        lib = BASE_LIB
        for old, new in (
            # A new function and a new method.
            ("#[wasm_bindgen]\nimpl Handle {", "#[wasm_bindgen]\npub fn rules() -> u32 { 0 }\n\n#[wasm_bindgen]\nimpl Handle {\n    pub fn close(&self) {}"),
            # A new optional trailing argument, in both forms.
            ('"ContourOptions | null")] options: JsValue,\n',
             '"ContourOptions | null")] options: JsValue,\n        #[wasm_bindgen(unchecked_optional_param_type = "AsyncOptions | null")] more: JsValue,\n'),
            ("bytes: JsValue) -> Result<Handle", "bytes: JsValue, label: Option<String>) -> Result<Handle"),
            # Wider arguments, an argument made optional, a renamed argument.
            ('"Float64Array")] levels', '"Float64Array | number[]")] levels'),
            ("pub fn message(&self, index: u32)", "pub fn message(&self, index: JsValue)"),
            ("limit: Option<u32>", "max: Option<u32>"),
            # A return that can no longer be empty, and a new variant.
            ('unchecked_return_type = "string | null"', 'unchecked_return_type = "string"'),
            (r'"\"f32\" | \"f64\""', r'"\"f32\" | \"f64\" | \"f16\""'),
            # A new field on a returned object, and a Rust rename under the same js_name.
            ("range: ColorRange }", "range: ColorRange; t0: number }"),
            ("pub fn combine_ops()", "pub fn list_ops()"),
        ):
            lib = edited(old, new, lib)
        self.assertEqual(export_problems(new_lib=lib), [])

    def test_a_string_literal_union_widened_to_string_passes(self):
        lib = edited(r'"\"f32\" | \"f64\""', '"string"')
        self.assertEqual(export_problems(new_lib=lib), [])

    def test_an_argument_of_string_literals_widened_to_string_passes(self):
        old = edited("index: u32)", '#[wasm_bindgen(unchecked_param_type = "\\"a\\" | \\"b\\"")] index: JsValue)')
        new = edited("index: u32)", '#[wasm_bindgen(unchecked_param_type = "string")] index: JsValue)')
        self.assertEqual(export_problems(old, new), [])
        self.assertEqual(
            export_problems(new, old),
            ['method `Handle.message` argument 1 (`index`): narrowed, no longer accepts `string` (was `string`, now `"a" | "b"`)'],
        )

    def test_comments_and_docs_are_not_api(self):
        lib = BASE_LIB.replace("/// Opens bytes.", "/// Opens the bytes; `fn gone()` here is prose.\n// pub fn x() {}")
        self.assertEqual(export_problems(new_lib=lib), [])


class ExportRules(unittest.TestCase):
    """What the reader refuses rather than guess at."""

    def assertRefused(self, lib: str, needle: str) -> None:
        with self.assertRaises(chk.CheckError) as e:
            chk.Crate(crate_sources(lib))
        self.assertIn(needle, str(e.exception))

    def test_a_key_with_no_rule_is_an_error(self):
        for key in ("constructor", "getter", "skip", "skip_typescript"):
            with self.subTest(key=key):
                self.assertRefused(edited("    pub fn count(", f"    #[wasm_bindgen({key})]\n    pub fn count("), key)
        self.assertRefused(edited("#[wasm_bindgen(js_name = FieldHandle)]", "#[wasm_bindgen(js_name = FieldHandle, inspectable)]"), "inspectable")

    def test_a_rust_type_with_no_rule_is_an_error(self):
        self.assertRefused(edited("index: u32)", "index: HashMap<u32, u32>)"), "HashMap")

    def test_a_pub_field_on_an_exported_struct_is_an_error(self):
        self.assertRefused(edited("    values: Vec<f64>,", "    pub values: Vec<f64>,"), "`pub` field")

    def test_an_async_export_is_an_error(self):
        self.assertRefused(edited("pub fn count(&self)", "pub async fn count(&self)"), "async fn")

    def test_an_exported_enum_is_an_error(self):
        self.assertRefused(BASE_LIB + "\n#[wasm_bindgen]\npub enum Mode { A, B }\n", "`enum`")

    def test_a_private_free_function_is_an_error(self):
        self.assertRefused(edited("#[wasm_bindgen]\npub fn open(", "#[wasm_bindgen]\nfn open("), "only a `pub` function")

    def test_a_cfg_attr_bindgen_is_an_error(self):
        self.assertRefused(edited("    pub fn count(", '    #[cfg_attr(feature = "x", wasm_bindgen(js_name = n))]\n    pub fn count('), "cfg_attr")

    def test_a_module_with_no_file_is_an_error(self):
        with self.assertRaises(chk.CheckError):
            chk.Crate({LIB: BASE_LIB})

    def test_unbalanced_source_is_an_error(self):
        self.assertRefused(BASE_LIB + "\nfn broken() {", "unclosed")

    def test_a_duplicate_export_is_an_error(self):
        self.assertRefused(edited("pub fn combine_ops()", "pub fn combine_ops2()", BASE_LIB) + "\n#[wasm_bindgen(js_name = combineOps)]\npub fn more() {}\n", "exported twice")


class TypeScriptTypes(unittest.TestCase):
    def test_types_parse_and_print(self):
        for text in (
            "Map<string, Uint8Array | ObjectRanges | null> | Record<string, Uint8Array | ObjectRanges | null>",
            "Promise<{ values: Float32Array; bounds: [number, number, number, number] }>",
            '"f32" | "f64"',
            "{ offset: number; bytes?: Uint8Array }[]",
            "(string | null)[]",
        ):
            with self.subTest(text=text):
                self.assertEqual(chk.show(chk.ts_parse(text, "t")), text)

    def test_array_generic_is_an_array(self):
        self.assertEqual(chk.show(chk.ts_parse("Array<number>", "t")), "number[]")

    def test_unreadable_types_are_errors(self):
        for text in ("(a: number) => void", "keyof X", "string[] | number[]", "{ readonly a: number }", "Map<string"):
            with self.subTest(text=text), self.assertRaises(chk.CheckError):
                chk.ts_parse(text, "t")


def hand_written_problems(old_lib: str = BASE_LIB, new_lib: str = BASE_LIB, old_zarr: str = BASE_ZARR,
                          new_zarr: str = BASE_ZARR) -> list[str]:
    old = chk.hand_written(crate_sources(old_lib, old_zarr))
    new = chk.hand_written(crate_sources(new_lib, new_zarr))
    params, returns = chk.wasm_types(list(crate_sources(old_lib, old_zarr).values()) + list(crate_sources(new_lib, new_zarr).values()))
    return chk.check_hand_written_fields(old, new, params | {"AsyncOptions"}, returns)


class HandWrittenInterfaces(unittest.TestCase):
    """The interfaces the crate writes out, field by field (#1914)."""

    def test_they_are_read_with_a_direction(self):
        self.assertEqual(sorted(chk.hand_written(crate_sources())), ["AsyncOptions", "ObjectRanges", "RenderedRaster"])
        self.assertEqual(hand_written_problems(), [])

    def test_a_removed_or_renamed_interface_fails(self):
        lib = edited("export interface RenderedRaster {", "export interface Raster {")
        self.assertEqual(hand_written_problems(new_lib=lib), ["hand-written `RenderedRaster` removed or renamed"])

    def test_a_removed_field_fails(self):
        lib = edited("  rgba: Uint8Array;\n", "")
        self.assertEqual(hand_written_problems(new_lib=lib), ["RenderedRaster.rgba: field removed"])

    def test_an_output_field_made_optional_or_nullable_fails(self):
        self.assertEqual(
            hand_written_problems(new_lib=edited("  width: number;", "  width?: number;")),
            ["RenderedRaster.width: no longer required on an output type"],
        )
        self.assertEqual(
            hand_written_problems(new_lib=edited("  width: number;", "  width: number | null;")),
            ["RenderedRaster.width: may now be empty, gained `null` (was `number`, now `number | null`)"],
        )

    def test_an_input_field_made_required_or_narrowed_fails(self):
        self.assertEqual(
            hand_written_problems(new_lib=edited("signal?: AbortSignal | null;", "signal: AbortSignal | null;")),
            ["AsyncOptions.signal: now required on an input type"],
        )
        self.assertEqual(
            hand_written_problems(new_lib=edited("signal?: AbortSignal | null;", "signal?: AbortSignal;")),
            ["AsyncOptions.signal: narrowed, no longer accepts `null` (was `AbortSignal | null`, now `AbortSignal`)"],
        )

    def test_a_new_required_field_on_an_input_interface_fails(self):
        zarr = edited("  size: number;\n", "  size: number;\n  etag: string;\n", BASE_ZARR)
        self.assertEqual(hand_written_problems(new_zarr=zarr), ["ObjectRanges.etag: a new required field on an input type"])

    def test_a_nested_field_removed_fails(self):
        zarr = edited("{ offset: number; bytes: Uint8Array }", "{ bytes: Uint8Array }", BASE_ZARR)
        self.assertEqual(hand_written_problems(new_zarr=zarr), ["ObjectRanges.ranges[].offset: field removed"])

    def test_additions_pass(self):
        lib = edited("  range: ColorRange;\n", "  range: ColorRange;\n  height: number;\n")
        lib = edited("signal?: AbortSignal | null;", "signal?: AbortSignal | null;\n  priority?: number;", lib)
        lib += '\n#[wasm_bindgen(typescript_custom_section)]\nconst MORE: &str = "export interface Extra { a: number }";\n'
        self.assertEqual(hand_written_problems(new_lib=lib), [])

    def test_a_generated_section_is_not_hand_written(self):
        lib = BASE_LIB + '\n#[wasm_bindgen(typescript_custom_section)]\nconst API: &str = include_str!("api.generated.d.ts");\n'
        self.assertEqual(sorted(chk.hand_written(crate_sources(lib))), ["AsyncOptions", "ObjectRanges", "RenderedRaster"])

    def test_a_section_of_another_form_is_an_error(self):
        lib = BASE_LIB + '\n#[wasm_bindgen(typescript_custom_section)]\nconst API: &str = concat!("export interface X {}");\n'
        with self.assertRaises(chk.CheckError):
            chk.hand_written(crate_sources(lib))


RENAMES_SOURCE = '''
RENAMES: dict[str, str] = {
    # A comment.
    "Error": "ApiError",
}
'''


class Renames(unittest.TestCase):
    def test_renames_are_read(self):
        self.assertEqual(chk.parse_renames(RENAMES_SOURCE, "gen"), {"Error": "ApiError"})
        self.assertEqual(chk.parse_renames('RENAMES = {"A": "B"}\n', "gen"), {"A": "B"})
        real = (chk.REPO / chk.GENERATOR).read_text(encoding="utf-8")
        self.assertIn("Error", chk.parse_renames(real, chk.GENERATOR))

    def test_a_renames_table_this_script_cannot_read_is_an_error(self):
        for text in ("X = 1\n", "RENAMES = dict(a='b')\n", "RENAMES = {'a': 1}\n", "def (:\n"):
            with self.subTest(text=text), self.assertRaises(chk.CheckError):
                chk.parse_renames(text, "gen")

    def test_a_removed_or_changed_rename_fails(self):
        old = {"Error": "ApiError"}
        self.assertEqual(
            chk.check_renames(old, {}, ["Error"]),
            ["RENAMES['Error'] removed: the TypeScript name `ApiError` becomes `Error`"],
        )
        self.assertEqual(
            chk.check_renames(old, {"Error": "FieldglassError"}, ["Error"]),
            ["RENAMES['Error']: the TypeScript name `ApiError` is now `FieldglassError`"],
        )

    def test_a_new_rename_of_a_type_the_tag_declared_fails(self):
        self.assertEqual(
            chk.check_renames({}, {"Stats": "FieldStats"}, ["Stats"]),
            ["RENAMES['Stats'] added: the TypeScript name `Stats` the tag declared becomes `FieldStats`"],
        )

    def test_a_new_rename_of_a_new_type_passes(self):
        self.assertEqual(chk.check_renames({"Error": "ApiError"}, {"Error": "ApiError", "Fresh": "Newer"}, ["Error"]), [])


def git(root: Path, *args: str) -> None:
    env = {
        **os.environ,
        "GIT_AUTHOR_NAME": "test",
        "GIT_AUTHOR_EMAIL": "test@example.invalid",
        "GIT_COMMITTER_NAME": "test",
        "GIT_COMMITTER_EMAIL": "test@example.invalid",
        "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_CONFIG_NOSYSTEM": "1",
    }
    # A hook runs with GIT_DIR and GIT_INDEX_FILE set to the outer repository;
    # left in place they would point these commands at it.
    for key in ("GIT_DIR", "GIT_INDEX_FILE", "GIT_WORK_TREE"):
        env.pop(key, None)
    subprocess.run(["git", "-C", str(root), *args], check=True, capture_output=True, env=env)


# The tag's exports in the end-to-end repository.
E2E_EXPORTS = r'''
#[wasm_bindgen]
pub struct Handle {
    session: u32,
}

#[wasm_bindgen]
pub fn open(#[wasm_bindgen(unchecked_param_type = "Uint8Array")] bytes: JsValue) -> Result<Handle, JsValue> {
    todo!()
}

#[wasm_bindgen]
impl Handle {
    #[wasm_bindgen(unchecked_return_type = "number[]")]
    pub fn contours(&self, levels: &[f64]) -> Result<JsValue, JsValue> {
        todo!()
    }
}
'''


class EndToEnd(unittest.TestCase):
    """`main` over a scratch repository: the tag read through `git show`."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.write(base_schema(), base_package(), SENT)
        git(self.root, "init", "-q")
        git(self.root, "add", "-A")
        git(self.root, "commit", "-q", "-m", "base")
        git(self.root, "tag", "v1.0.0")

    def tearDown(self):
        self.tmp.cleanup()

    def write(self, schema: dict, package: dict, sent: list[str], release: str = "patch", version: str = "0.6.1",
              wasm: str = 'unchecked_param_type = "Opts"',
              interfaces: str = "export interface RenderedRaster {} export interface ObjectRanges {} export interface AsyncOptions {}",
              exports: str = E2E_EXPORTS, renames: str = RENAMES_SOURCE, bindgen: str = "0.2.130",
              throw: str = "fn throw(e: fieldglass::Out) -> JsValue { todo!() }") -> None:
        for rel, text in (
            (chk.RELEASE_TYPE, f"# the next release\n{release}\n"),
            (chk.WORKSPACE_MANIFEST, f'[workspace.package]\nversion = "{version}"\n'),
            ("crates/fieldglass-core/Cargo.toml", "[package]\nversion.workspace = true\n"),
            (f"{chk.WASM_SRC}/lib.rs", f"// {wasm}\nconst A: &str = \"{interfaces}\";\n{throw}\n{exports}"),
            (chk.GENERATOR, renames),
            (chk.LOCKFILE, f'[[package]]\nname = "wasm-bindgen"\nversion = "{bindgen}"\n'),
            (chk.SCHEMA, json.dumps(schema, indent=2)),
            (chk.PACKAGE, json.dumps(package, indent=2)),
            (chk.API_RULES, "const SENT: &[&str] = &[" + "".join(f'"{n}",' for n in sent) + "];\n"),
        ):
            path = self.root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")

    def test_the_tagged_tree_passes(self):
        self.assertEqual(chk.main(["--baseline", "v1.0.0", "--root", str(self.root)]), 0)

    def test_a_break_in_the_working_tree_fails(self):
        schema = base_schema()
        schema["$defs"]["Opts"]["required"].append("scale")
        package = base_package()
        package["contributes"]["commands"].clear()
        self.write(schema, package, SENT)
        problems, _ = chk.run(self.root, "v1.0.0")
        self.assertEqual(len(problems), 2, problems)
        self.assertEqual(chk.main(["--baseline", "v1.0.0", "--root", str(self.root)]), 1)

    def broken(self, **kwargs) -> None:
        schema = base_schema()
        schema["$defs"]["Opts"]["required"].append("scale")
        self.write(schema, base_package(), SENT, **kwargs)

    def main(self) -> int:
        return chk.main(["--baseline", "v1.0.0", "--root", str(self.root)])

    def test_a_break_in_a_minor_cycle_is_a_warning(self):
        self.broken(release="minor")
        self.assertEqual(self.main(), 0)

    def test_a_break_in_a_patch_cycle_fails(self):
        self.broken(release="patch")
        self.assertEqual(self.main(), 1)

    def test_major_is_an_error_on_0x_and_allows_breaks_from_1_0(self):
        self.broken(release="major")
        self.assertEqual(self.main(), 1)
        self.broken(release="major", version="1.2.0")
        self.assertEqual(self.main(), 0)
        self.broken(release="minor", version="1.2.0")
        self.assertEqual(self.main(), 1)

    def test_a_nullable_output_field_is_a_warning_in_a_minor_cycle(self):
        schema = base_schema()
        schema["$defs"]["Out"]["properties"]["name"]["type"] = ["string", "null"]
        self.write(schema, base_package(), SENT, release="minor")
        problems, _ = chk.run(self.root, "v1.0.0")
        self.assertEqual(problems, [f"{chk.SCHEMA}: Out.name: newly accepts `null` on an output type"])
        self.assertEqual(self.main(), 0)
        self.write(schema, base_package(), SENT, release="patch")
        self.assertEqual(self.main(), 1)

    def test_an_editor_that_stops_matching_is_a_warning_in_a_minor_cycle(self):
        package = base_package()
        package["contributes"]["customEditors"][0]["priority"] = "option"
        package["contributes"]["languages"][0]["extensions"].pop()
        self.write(base_schema(), package, SENT, release="minor")
        problems, _ = chk.run(self.root, "v1.0.0")
        self.assertEqual(
            problems,
            [
                f"{chk.PACKAGE}: language 'fieldglass-grib1': extension '.grib1' removed",
                f"{chk.PACKAGE}: custom editor 'fieldglass.viewer': priority 'default' is now 'option'",
            ],
        )
        self.assertEqual(self.main(), 0)
        self.write(base_schema(), package, SENT, release="patch")
        self.assertEqual(self.main(), 1)

    def test_a_host_type_outside_the_schema_fails(self):
        self.write(base_schema(), base_package(), SENT, wasm='unchecked_param_type = "Nowhere"')
        self.assertEqual(self.main(), 1)

    def test_a_working_tree_with_no_throw_fails(self):
        # What the host throws is read off `throw`; without it the thrown
        # type would drop out of the output roots unseen.
        self.write(base_schema(), base_package(), SENT, throw="fn raise(e: fieldglass::Out) {}")
        with self.assertRaises(chk.CheckError) as e:
            chk.run(self.root, "v1.0.0")
        self.assertIn("fn throw", str(e.exception))
        self.assertEqual(self.main(), 1)

    def test_a_missing_tag_fails(self):
        self.assertEqual(chk.main(["--baseline", "v9.9.9", "--root", str(self.root)]), 1)

    def test_a_browser_argument_at_the_tag_keeps_its_input_rule(self):
        # The tag takes `Window` as an argument; the working tree drops the
        # attribute and adds a required key. Only the tag's sources say the
        # type is input (it is a feature root, so output on its own).
        self.write(window_schema(), base_package(), SENT, wasm='unchecked_param_type = "Window"')
        git(self.root, "add", "-A")
        git(self.root, "commit", "-q", "-m", "window")
        git(self.root, "tag", "v1.1.0")
        schema = window_schema()
        schema["$defs"]["Window"]["properties"]["stride"] = {"type": "integer", "format": "uint32", "minimum": 0}
        schema["$defs"]["Window"]["required"].append("stride")
        self.write(schema, base_package(), SENT, wasm="no attribute")
        problems, _ = chk.run(self.root, "v1.1.0")
        self.assertEqual(problems, [f"{chk.SCHEMA}: Window.stride: newly required on an input type"])
        self.assertEqual(chk.main(["--baseline", "v1.1.0", "--root", str(self.root)]), 1)

    def test_a_removed_method_fails_the_run_naming_it(self):
        start = E2E_EXPORTS.index("    #[wasm_bindgen(unchecked_return_type")
        self.write(base_schema(), base_package(), SENT, exports=E2E_EXPORTS[:start] + "}\n")
        problems, _ = chk.run(self.root, "v1.0.0")
        self.assertEqual(len(problems), 1, problems)
        self.assertTrue(problems[0].startswith(f"{chk.WASM_SRC}: method `Handle.contours` removed or renamed"), problems)
        self.assertEqual(self.main(), 1)

    def test_a_renamed_export_fails_the_run(self):
        self.write(base_schema(), base_package(), SENT,
                   exports=E2E_EXPORTS.replace("#[wasm_bindgen]\npub fn open", "#[wasm_bindgen(js_name = load)]\npub fn open"))
        problems, _ = chk.run(self.root, "v1.0.0")
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("function `open` removed or renamed", problems[0])
        self.assertEqual(self.main(), 1)

    def test_a_new_required_argument_fails_in_a_patch_and_warns_in_a_minor(self):
        exports = E2E_EXPORTS.replace("bytes: JsValue)", "bytes: JsValue, strict: bool)")
        self.write(base_schema(), base_package(), SENT, exports=exports)
        problems, _ = chk.run(self.root, "v1.0.0")
        self.assertEqual(problems, [f"{chk.WASM_SRC}: function `open` argument 2 (`strict`): a new required argument"])
        self.assertEqual(self.main(), 1)
        self.write(base_schema(), base_package(), SENT, exports=exports, release="minor")
        self.assertEqual(self.main(), 0)

    def test_a_new_export_and_a_new_optional_argument_pass(self):
        exports = E2E_EXPORTS.replace("bytes: JsValue)", "bytes: JsValue, label: Option<String>)")
        exports += "\n#[wasm_bindgen]\npub fn rules() -> u32 {\n    0\n}\n"
        self.write(base_schema(), base_package(), SENT, exports=exports)
        self.assertEqual(chk.run(self.root, "v1.0.0")[0], [])
        self.assertEqual(self.main(), 0)

    def test_each_side_reads_its_own_wasm_bindgen(self):
        # The tag built with 0.2.129, so `levels: &[f64]` was `Float64Array`
        # there; the same source under 0.2.130 widens and passes, and an
        # override of `Float64Array` under 0.2.130 is what the tag declared.
        exports = E2E_EXPORTS.replace("levels: &[f64]", '#[wasm_bindgen(unchecked_param_type = "Float64Array")] levels: JsValue')
        self.write(base_schema(), base_package(), SENT, bindgen="0.2.129")
        git(self.root, "add", "-A")
        git(self.root, "commit", "-q", "-m", "129")
        git(self.root, "tag", "v1.1.0")
        self.write(base_schema(), base_package(), SENT, exports=exports)
        self.assertEqual(chk.run(self.root, "v1.1.0")[0], [])
        self.assertEqual(chk.run(self.root, "v1.0.0")[0], [
            f"{chk.WASM_SRC}: method `Handle.contours` argument 1 (`levels`): narrowed, no longer accepts `number[]` "
            "(was `Float64Array | number[]`, now `Float64Array`)"
        ])

    def test_a_removed_rename_fails_the_run(self):
        self.write(base_schema(), base_package(), SENT, renames="RENAMES: dict[str, str] = {}\n")
        problems, _ = chk.run(self.root, "v1.0.0")
        self.assertEqual(problems, [f"{chk.GENERATOR}: RENAMES['Error'] removed: the TypeScript name `ApiError` becomes `Error`"])
        self.assertEqual(self.main(), 1)

    def test_a_hand_written_field_removed_fails_the_run(self):
        section = (
            '\n#[wasm_bindgen(typescript_custom_section)]\n'
            'const R: &str = "export interface RenderedRaster { rgba: Uint8Array; width: number }";\n'
        )
        self.write(base_schema(), base_package(), SENT, exports=E2E_EXPORTS + section)
        git(self.root, "add", "-A")
        git(self.root, "commit", "-q", "-m", "raster")
        git(self.root, "tag", "v1.1.0")
        self.write(base_schema(), base_package(), SENT, exports=E2E_EXPORTS + section.replace(" width: number", ""))
        problems, _ = chk.run(self.root, "v1.1.0")
        self.assertEqual(problems, [f"{chk.WASM_SRC}: RenderedRaster.width: field removed"])

    def test_a_hand_written_entry_the_crate_dropped_fails_the_run(self):
        self.write(base_schema(), base_package(), SENT, interfaces="export interface RenderedRaster {}")
        with self.assertRaises(chk.CheckError):
            chk.run(self.root, "v1.0.0")
        self.assertEqual(self.main(), 1)


if __name__ == "__main__":
    unittest.main()
