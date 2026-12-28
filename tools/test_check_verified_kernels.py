#!/usr/bin/env python3
"""Unit tests for tools/check_verified_kernels.py.

    python3 tools/test_check_verified_kernels.py

The checker notices an absence — an include that went away, a path filter that
never covered a file — which is the kind of gate that rots into a green no-op
without anyone seeing it. So each way it could pass while having checked nothing
has a test named for it, and the last class runs it against this repository.
"""

from __future__ import annotations

import importlib.util
import tempfile
import unittest
from pathlib import Path

_spec = importlib.util.spec_from_file_location(
    "check_verified_kernels",
    Path(__file__).resolve().parent / "check_verified_kernels.py",
)
assert _spec and _spec.loader
chk = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(chk)

KERNEL = "crates/fieldglass-core/src/unpacking.rs"
PROOF = "#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures true))]\nfn f() {}\n"
INCLUDE = '#[path = "../../fieldglass-core/src/unpacking.rs"]\npub mod unpacking;\n'
WITHOUT_KERNEL = ["crates/fieldglass-verify/**", *(p.as_posix() for p in chk.SUPPORT)]


def workflow(
    watched: list[str],
    *,
    events: tuple[str, ...] = ("push", "pull_request", "merge_group"),
    filters: str = "",
    extra: str = "",
) -> str:
    """verify.yml in its #2431 shape: no path filter, one `WATCHED` list."""
    triggers = "".join(
        f"  {e}:\n"
        + ("    branches: [master]\n" if e == "push" else "")
        + (filters if e == "pull_request" else "")
        for e in events
    )
    block = "".join(f"            {g}\n" for g in watched)
    return (
        "name: Verify\n"
        "# a comment at the top level\n"
        "on:\n"
        f"{triggers}"
        "  # a comment among the triggers\n"
        "\n"
        "jobs:\n"
        "  changes:\n"
        "    steps:\n"
        "      - id: detect\n"
        "        env:\n"
        "          EVENT: ${{ github.event_name }}\n"
        "          WATCHED: |\n"
        f"{block}"
        "          AFTER: not/a/watched/path/**\n"
        "\n"
        "        run: |\n"
        "          echo not/a/watched/path/**\n"
        "  verus:\n"
        "    paths:\n"
        "      - 'not/a/trigger/**'\n"
        f"{extra}"
    )


def tree(
    root: Path,
    *,
    kernel: str | None = PROOF,
    include: str | None = INCLUDE,
    watched: list[str] | None = None,
    **shape: object,
) -> Path:
    """A repository with one kernel file, the verification crate, and verify.yml."""
    covered = ["crates/fieldglass-verify/**", KERNEL, *(p.as_posix() for p in chk.SUPPORT)]
    (root / "crates/fieldglass-core/src").mkdir(parents=True)
    (root / "crates/fieldglass-core/src/lib.rs").write_text("pub mod unpacking;\n", encoding="utf-8")
    if kernel is not None:
        (root / KERNEL).write_text(kernel, encoding="utf-8")
    (root / "crates/fieldglass-verify/src").mkdir(parents=True)
    # The verification crate's own sources are Verus throughout; they are not
    # kernels, whatever they contain.
    lib = "verus! { fn g() {} }\n// verus_spec\n" + (include or "")
    (root / "crates/fieldglass-verify/src/lib.rs").write_text(lib, encoding="utf-8")
    (root / ".github/workflows").mkdir(parents=True)
    (root / ".github/workflows/verify.yml").write_text(
        workflow(covered if watched is None else watched, **shape),  # type: ignore[arg-type]
        encoding="utf-8",
    )
    return root


class Catches(unittest.TestCase):
    def test_a_kernel_the_verification_crate_does_not_include(self):
        with tempfile.TemporaryDirectory() as tmp:
            problems = chk.check(tree(Path(tmp), include=None))
            self.assertEqual(len(problems), 1)
            self.assertIn(KERNEL, problems[0])
            self.assertIn("never checked", problems[0])

    def test_an_include_that_names_no_file(self):
        # A kernel renamed without updating the include: the old path dangles
        # and the new file is uncovered. Both are reported.
        with tempfile.TemporaryDirectory() as tmp:
            root = tree(Path(tmp))
            (root / KERNEL).rename(root / "crates/fieldglass-core/src/scale.rs")
            problems = chk.check(
                root_with_globs(root, ["crates/fieldglass-verify/**", "crates/**"])
            )
            self.assertTrue(any("names no file" in p for p in problems), problems)
            self.assertTrue(any("scale.rs" in p and "never checked" in p for p in problems))

    def test_a_kernel_missing_from_the_watched_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            problems = chk.check(tree(Path(tmp), watched=WITHOUT_KERNEL))
            self.assertEqual(len(problems), 1)
            self.assertIn("`WATCHED` does not cover", problems[0])
            self.assertIn(KERNEL, problems[0])

    def test_an_empty_watched_list(self):
        with tempfile.TemporaryDirectory() as tmp:
            problems = chk.check(tree(Path(tmp), watched=[]))
            self.assertEqual(problems, [f"{chk.WORKFLOW}: the `WATCHED` list is empty"])

    def test_no_watched_list_at_all(self):
        # The layout before #2431: the paths sat under `on:`, and there is no
        # list for the changes job to read.
        with tempfile.TemporaryDirectory() as tmp:
            root = tree(Path(tmp))
            path = root / ".github/workflows/verify.yml"
            text = path.read_text(encoding="utf-8").replace("WATCHED: |", "PATHS: |")
            path.write_text(text, encoding="utf-8")
            self.assertEqual(
                chk.check(root),
                [f"{chk.WORKFLOW}: expected one `WATCHED: |` list of paths, found 0"],
            )

    def test_a_second_watched_list(self):
        # Which one the job reads is not this checker's to guess.
        with tempfile.TemporaryDirectory() as tmp:
            extra = "    env:\n      WATCHED: |\n        crates/fieldglass-verify/**\n"
            self.assertEqual(
                chk.check(tree(Path(tmp), extra=extra)),
                [f"{chk.WORKFLOW}: expected one `WATCHED: |` list of paths, found 2"],
            )

    def test_the_list_ends_where_its_indent_does(self):
        # The `run: |` block after it names a path that is not watched.
        with tempfile.TemporaryDirectory() as tmp:
            text = (tree(Path(tmp)) / ".github/workflows/verify.yml").read_text(encoding="utf-8")
            (globs,) = chk.watched_paths(text)
            self.assertEqual(globs[0], "crates/fieldglass-verify/**")
            self.assertEqual(globs[-1], chk.SUPPORT[-1].as_posix())

    def test_a_blank_line_inside_the_list(self):
        # YAML keeps a literal block going over a blank line; so does this.
        with tempfile.TemporaryDirectory() as tmp:
            globs = ["crates/fieldglass-verify/**", "", KERNEL, *(p.as_posix() for p in chk.SUPPORT)]
            self.assertEqual(chk.check(tree(Path(tmp), watched=globs)), [])

    def test_a_missing_trigger(self):
        # Written out, so dropping one from the checker's list fails here.
        every = ("push", "pull_request", "merge_group")
        for event in every:
            with self.subTest(event=event), tempfile.TemporaryDirectory() as tmp:
                events = tuple(e for e in every if e != event)
                self.assertEqual(
                    chk.check(tree(Path(tmp), events=events)),
                    [f"{chk.WORKFLOW}: no `{event}:` trigger, so it does not run there"],
                )

    def test_a_path_filter_on_a_trigger(self):
        for key in ("paths", "paths-ignore"):
            with self.subTest(key=key), tempfile.TemporaryDirectory() as tmp:
                filters = f"    {key}:\n      - 'crates/**'\n"
                problems = chk.check(tree(Path(tmp), filters=filters))
                self.assertEqual(len(problems), 1, problems)
                self.assertIn(f"`pull_request` has a `{key}` filter", problems[0])

    def test_no_kernel_anywhere_is_a_failure_not_a_clean_run(self):
        with tempfile.TemporaryDirectory() as tmp:
            problems = chk.check(tree(Path(tmp), kernel="fn f() {}\n"))
            self.assertEqual(len(problems), 1)
            self.assertIn("has the layout moved", problems[0])

    def test_a_missing_workflow_is_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = tree(Path(tmp))
            (root / ".github/workflows/verify.yml").unlink()
            problems = chk.check(root)
            self.assertTrue(any("cannot read it" in p for p in problems), problems)

    def test_a_single_star_does_not_cross_directories(self):
        self.assertFalse(chk.glob_matches("crates/*.rs", KERNEL))
        self.assertTrue(chk.glob_matches("crates/**", KERNEL))
        self.assertTrue(chk.glob_matches("crates/fieldglass-core/src/*.rs", KERNEL))


class DisabledIncludes(unittest.TestCase):
    """An include that is present in the text but not live must not count.

    Each of these leaves `verify.sh` green over the remaining proofs while the
    kernel goes unverified, which is the drift this checker exists to catch.
    """

    def assert_kernel_unverified(self, include: str) -> list[str]:
        with tempfile.TemporaryDirectory() as tmp:
            problems = chk.check(tree(Path(tmp), include=include))
            self.assertTrue(
                any(KERNEL in p and "never checked" in p for p in problems), problems
            )
            return problems

    def test_a_line_commented_include(self):
        self.assert_kernel_unverified(
            '// #[path = "../../fieldglass-core/src/unpacking.rs"]\n// pub mod unpacking;\n'
        )

    def test_a_line_commented_mod_under_a_live_path(self):
        problems = self.assert_kernel_unverified(
            '#[path = "../../fieldglass-core/src/unpacking.rs"]\n// pub mod unpacking;\n'
        )
        self.assertTrue(any("not on a `mod NAME;`" in p for p in problems), problems)

    def test_a_block_commented_include(self):
        self.assert_kernel_unverified("/*\n" + INCLUDE + "*/\n")

    def test_a_nested_block_comment_around_the_include(self):
        self.assert_kernel_unverified("/* outer /* inner */\n" + INCLUDE + "*/\n")

    def test_a_cfg_disabled_include(self):
        problems = self.assert_kernel_unverified("#[cfg(any())]\n" + INCLUDE)
        self.assertTrue(any("carries a cfg" in p for p in problems), problems)

    def test_a_cfg_after_the_path_attribute(self):
        problems = self.assert_kernel_unverified(
            '#[path = "../../fieldglass-core/src/unpacking.rs"]\n#[cfg(any())]\npub mod unpacking;\n'
        )
        self.assertTrue(any("carries a cfg" in p for p in problems), problems)

    def test_a_cfg_attr_on_the_include(self):
        self.assert_kernel_unverified("#[cfg_attr(any(), ignore)]\n" + INCLUDE)

    def test_a_path_behind_cfg_attr_is_not_an_include(self):
        self.assert_kernel_unverified(
            '#[cfg_attr(any(), path = "../../fieldglass-core/src/unpacking.rs")]\npub mod unpacking;\n'
        )

    def test_an_include_nested_in_a_disabled_module(self):
        problems = self.assert_kernel_unverified(
            "#[cfg(any())]\nmod off {\n" + INCLUDE + "}\n"
        )
        self.assertTrue(any("nested inside a block" in p for p in problems), problems)

    def test_a_path_on_an_inline_module_includes_nothing(self):
        problems = self.assert_kernel_unverified(
            '#[path = "../../fieldglass-core/src/unpacking.rs"]\npub mod unpacking {}\n'
        )
        self.assertTrue(any("not on a `mod NAME;`" in p for p in problems), problems)


class SupportFiles(unittest.TestCase):
    def test_a_support_file_missing_from_the_workflow(self):
        with tempfile.TemporaryDirectory() as tmp:
            globs = ["crates/fieldglass-verify/**", KERNEL, "crates/fieldglass-core/src/bits.rs"]
            problems = chk.check(tree(Path(tmp), watched=globs))
            self.assertEqual(len(problems), 3, problems)
            for name in ("error.rs", "lib.rs", "Cargo.toml"):
                self.assertTrue(any(name in p and "`WATCHED`" in p for p in problems), (name, problems))


def root_with_globs(root: Path, globs: list[str]) -> Path:
    (root / ".github/workflows/verify.yml").write_text(workflow(globs), encoding="utf-8")
    return root


class LetsThrough(unittest.TestCase):
    def test_an_included_and_covered_kernel(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(chk.check(tree(Path(tmp))), [])

    def test_attributes_and_visibility_around_a_live_include(self):
        # `pub(crate)`, a lint allow and a doc comment are not a cfg, and a
        # `//` inside the path string is not a comment.
        with tempfile.TemporaryDirectory() as tmp:
            include = (
                "/// The kernel.\n#[allow(dead_code)]\n"
                '#[path = "../..//fieldglass-core/src/unpacking.rs"]\npub(crate) mod unpacking;\n'
            )
            self.assertEqual(chk.check(tree(Path(tmp), include=include)), [])

    def test_a_directory_glob_covers_the_kernel(self):
        with tempfile.TemporaryDirectory() as tmp:
            globs = ["crates/fieldglass-verify/**", "crates/fieldglass-core/**"]
            self.assertEqual(chk.check(tree(Path(tmp), watched=globs)), [])

    def test_build_directories_are_not_walked(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = tree(Path(tmp))
            vendored = root / "crates/fieldglass-core/target/package/vstd/src"
            vendored.mkdir(parents=True)
            (vendored / "lib.rs").write_text(PROOF, encoding="utf-8")
            self.assertEqual(chk.check(root), [])


class TheRepoItselfPasses(unittest.TestCase):
    """The real check, against the real tree."""

    def test_the_kernel_files_are_the_ones_found(self):
        # Pinned by path, so a new kernel file — or a lost one — comes past a
        # reviewer here rather than quietly changing what is verified.
        found = [p.as_posix() for p in chk.kernel_files(chk.REPO)]
        self.assertEqual(
            found,
            [
                "crates/fieldglass-core/src/bitmap.rs",
                "crates/fieldglass-core/src/bits/reader.rs",
                "crates/fieldglass-core/src/byte_shuffle.rs",
                "crates/fieldglass-core/src/packing_groups.rs",
                "crates/fieldglass-core/src/spatial_differencing.rs",
                KERNEL,
                "crates/fieldglass-netcdf/src/classic/layout.rs",
            ],
        )

    def test_every_kernel_is_included_and_covered(self):
        self.assertEqual(chk.check(), [])

    def test_the_watched_list_is_the_one_the_detection_step_reads(self):
        # The list is an env value of the `detect` step, whose script reads it
        # as "${WATCHED}". Renaming either side, or moving the list out of the
        # step, would leave this checker reading a list nothing uses.
        text = (chk.REPO / chk.WORKFLOW).read_text(encoding="utf-8")
        (globs,) = chk.watched_paths(text)
        self.assertIn("crates/fieldglass-verify/**", globs)
        step = text.split("        id: detect\n", 1)[1].split("\n      - ", 1)[0]
        self.assertIn("          WATCHED: |\n", step)
        self.assertIn('done <<< "${WATCHED}"', step)


if __name__ == "__main__":
    unittest.main()
