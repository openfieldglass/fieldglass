#!/usr/bin/env python3
"""Self-test for `check_debug_format.py`.

    python3 tools/test_check_debug_format.py

The scan is run over small source trees written to a temporary directory, so
the walk that decides which files are test code is exercised too, and once over
the real workspace.
"""

from __future__ import annotations

import re
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_debug_format as checker  # noqa: E402

LIB = "crates/c/src/lib.rs"


def keys_of(files: dict[str, str]) -> list[str]:
    """The site keys found in a tree of `crates/c/src` files."""
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        for name, text in files.items():
            path = root / "crates" / "c" / "src" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
        found, _ = checker.find_sites(root)
    return [text for _, _, text in found]


def sites_of(files: dict[str, str]) -> list[str]:
    """The same, without the `in fn` a bare string's key ends with."""
    return [re.sub(r" in fn \w+$", "", key) for key in keys_of(files)]


def found(source: str) -> list[str]:
    return sites_of({"lib.rs": source})


class Placeholders(unittest.TestCase):
    def test_a_new_vec_in_an_error_message_fails(self):
        source = 'fn f(v: Vec<u8>) -> E { E::Parse(format!("bad shape {v:?}")) }'
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / LIB
            path.parent.mkdir(parents=True)
            path.write_text(source, encoding="utf-8")
            sites, _ = checker.find_sites(Path(temp))
        errors = checker.check(sites, {})
        self.assertEqual(len(errors), 1)
        self.assertIn(f"{LIB}:1: Debug formatting", errors[0])

    def test_every_debug_spec(self):
        for spec in ["{:?}", "{x:?}", "{0:?}", "{:#?}", "{:>8?}", "{:08.3?}", "{x:width$?}", "{:x?}", "{:? }"]:
            with self.subTest(spec=spec):
                self.assertTrue(checker.is_debug_format(f"a {spec} b"))

    def test_escaped_braces_are_not_a_placeholder(self):
        self.assertEqual(found('fn f() { format!("write {{:?}} or {{x:?}}"); }'), [])
        self.assertEqual(found('fn f() { format!("{{{x:?}}}"); }'), ["{{{x:?}}}"])

    def test_other_specs_pass(self):
        self.assertEqual(found('fn f() { format!("{x} {:>8} {:.3} {:?<5} why?"); }'), [])

    def test_every_way_of_writing_the_string(self):
        source = """
            #[derive(Error)]
            enum E { #[error("bad {0:?}")] Bad(Vec<u8>) }
            fn f() {
                writeln!(out, r#"raw "{a:?}""#);
                format!(concat!("one {b:", "?} two"), b = b);
                Error::invalid_option(format!(
                    "over \\
                     lines {c:\\
                     ?}"
                ));
                my_refusal!("own macro {d:?}");
            }
        """
        self.assertEqual(
            found(source),
            ["bad {0:?}", 'raw "{a:?}"', "one {b:?} two", "over lines {c:?}", "own macro {d:?}"],
        )

    def test_comments_and_character_literals_are_not_strings(self):
        source = """
            /// Shows `"{:?}"`.
            /* "{:?}" /* nested */ "{:?}" */
            fn f<'a>(x: &'a str) { let q = '"'; let e = '\\''; format!("{x:?}"); }
        """
        self.assertEqual(found(source), ["{x:?}"])

    def test_assertions_are_not_counted(self):
        names = sorted(checker.UNCOUNTED_MACROS)
        body = "".join(f'{name}!(a, "{{x:?}}", format!("{{y:?}}"));\n' for name in names)
        self.assertEqual(found(f"fn f() {{ {body} }}"), [])


class TestCode(unittest.TestCase):
    def test_a_test_module_is_skipped(self):
        source = """
            #[cfg(test)]
            mod tests { fn f() { format!("{a:?}"); } }
            #[test]
            fn t() { format!("{b:?}"); }
            #[cfg(all(test, feature = "x"))]
            #[allow(dead_code)]
            fn u() { format!("{c:?}"); }
            #[cfg(test)]
            pub(crate) fn v<A, B>() { format!("{e:?}"); }
            fn real() { format!("{d:?}"); }
        """
        self.assertEqual(found(source), ["{d:?}"])

    def test_code_that_also_ships_is_scanned(self):
        for cfg in ["not(test)", 'any(test, feature = "testing")', 'all(unix, not(test))', 'feature = "test"']:
            with self.subTest(cfg=cfg):
                self.assertEqual(found(f'#[cfg({cfg})]\nfn f() {{ format!("{{a:?}}"); }}'), ["{a:?}"])

    def test_a_gated_field_does_not_hide_what_follows(self):
        source = """
            struct S {
                #[cfg(test)]
                pub(crate) seen: u32,
                #[doc = "{a:?}"]
                b: u32,
            }
        """
        self.assertEqual(found(source), ["{a:?}"])

    def test_an_inner_attribute_gates_only_its_own_scope(self):
        inner = 'mod m { #![cfg(test)] }\nfn f() { format!("{a:?}"); }'
        self.assertEqual(found(inner), ["{a:?}"])
        self.assertEqual(found('#![cfg(test)]\nfn f() { format!("{a:?}"); }'), [])

    def test_panics_are_counted(self):
        # The Node addon shows a caught panic's payload to the user.
        for name in ["panic", "unreachable", "todo", "unimplemented"]:
            with self.subTest(name=name):
                self.assertEqual(found(f'fn f() {{ {name}!("no {{x:?}}"); }}'), ["no {x:?}"])

    def test_a_shipped_module_named_tests_is_scanned(self):
        files = {"lib.rs": "pub mod tests;\n", "tests/mod.rs": 'fn f() { format!("got {a:?}"); }'}
        self.assertEqual(sites_of(files), ["got {a:?}"])
        files["lib.rs"] = "#[cfg(test)]\nmod tests;\n"
        self.assertEqual(sites_of(files), [])

    def test_the_files_of_a_test_module_are_skipped(self):
        site = 'fn f() { format!("{a:?}"); }'
        files = {
            "lib.rs": "#[cfg(test)]\nmod checks;\nmod real;\n",
            "checks.rs": f"mod helpers;\n{site}",
            "checks/helpers.rs": site,
            "real.rs": "#[cfg(test)]\nmod tests;\n",
            "real/tests.rs": site,
            "real/tests/more.rs": site,
        }
        self.assertEqual(sites_of(files), [])
        files["real.rs"] = f"mod tests_of_nothing;\n{site}"
        del files["real/tests.rs"]
        # Nothing declares `real/tests/more.rs` now, so it is read too.
        self.assertEqual(len(sites_of(files)), 2)


class BarePlaceholders(unittest.TestCase):
    def test_the_key_names_the_arguments_and_the_fn(self):
        source = """
            fn shown(value: f64) -> String {
                match 1 {
                    0 => format!("{:?}", value as f32),
                    1 => format!("{:?}, {:?}", a.b(1, "x"), c,),
                    _ => format!("{value:?}"),
                }
            }
            const SPEC: &str = "{:?}";
            fn outer() { fn inner() {} format!(concat!("{", ":?}"), v); }
            fn whole() { fn part() { format!("{v:?}"); } }
        """
        self.assertEqual(
            keys_of({"lib.rs": source}),
            [
                "{:?}, value as f32 in fn shown",
                '{:?}, {:?}, a.b(1, "x"), c in fn shown',
                "{value:?} in fn shown",
                "{:?}",
                "{:?}, v in fn outer",
                "{v:?} in fn part",
            ],
        )

    def test_a_worded_string_is_its_own_key(self):
        self.assertEqual(keys_of({"lib.rs": 'fn f() { format!("got {:?}", v); }'}), ["got {:?}"])
        self.assertEqual(keys_of({"lib.rs": 'fn f() { format!("{{a}} {:?}", v); }'}), ["{{a}} {:?}"])

    def test_trading_one_bare_site_for_another_fails(self):
        before = 'fn a(value: f64) { format!("{value:?}"); }\nfn b() {}'
        after = 'fn a() {}\nfn b(value: Vec<u8>) { format!("{value:?}"); }'
        key = (LIB, "{value:?} in fn a")
        allowed = {key: (1, "a float")}
        self.assertEqual(checker.check([(LIB, 1, keys_of({"lib.rs": before})[0])], allowed), [])
        errors = checker.check([(LIB, 2, keys_of({"lib.rs": after})[0])], allowed)
        self.assertEqual(len(errors), 2, errors)


class AllowList(unittest.TestCase):
    SITE = [(LIB, 3, "{a:?}")]
    KEY = (LIB, "{a:?}")

    def test_a_listed_site_passes_wherever_it_moves(self):
        allowed = {self.KEY: (1, "a &str")}
        self.assertEqual(checker.check([(LIB, 900, "{a:?}")], allowed), [])

    def test_a_second_copy_of_a_listed_string_fails(self):
        errors = checker.check(self.SITE * 2, {self.KEY: (1, "a &str")})
        self.assertIn("2 found, 1 allowed", errors[0])

    def test_a_stale_entry_fails(self):
        for sites, count in [([], 1), (self.SITE, 2)]:
            with self.subTest(count=count):
                errors = checker.check(sites, {self.KEY: (count, "a &str")})
                self.assertTrue(errors[0].startswith("stale entry"), errors)

    def test_an_entry_needs_a_reason(self):
        self.assertIn("no reason", checker.check(self.SITE, {self.KEY: (1, " ")})[0])


class Workspace(unittest.TestCase):
    def test_this_workspace_passes(self):
        self.assertEqual(checker.main([]), 0)


if __name__ == "__main__":
    unittest.main()
