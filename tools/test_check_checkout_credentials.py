#!/usr/bin/env python3
"""Unit tests for tools/check_checkout_credentials.py.

Each failure the checker raises, and each shape it must let through, is pinned
here against a small synthetic workflow, plus the real repository. Run:

    python3 tools/test_check_checkout_credentials.py
"""

from __future__ import annotations

import importlib.util
import unittest
from pathlib import Path

_spec = importlib.util.spec_from_file_location(
    "check_checkout_credentials",
    Path(__file__).resolve().parent / "check_checkout_credentials.py",
)
assert _spec and _spec.loader
chk = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(chk)

SHA = "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1"


def workflow(*steps: str) -> str:
    body = "".join(steps)
    return f"name: t\non: push\njobs:\n  a:\n    runs-on: ubuntu-latest\n    steps:\n{body}"


def problems(*steps: str) -> list[str]:
    return chk.check_text(workflow(*steps), "t.yml")


class CheckoutCredentials(unittest.TestCase):
    def test_bare_checkout_fails(self):
        out = problems(f"      - uses: {SHA}\n")
        self.assertEqual(len(out), 1)
        self.assertIn("t.yml:7", out[0])
        self.assertIn("job `a`", out[0])

    def test_unpinned_tag_checkout_fails(self):
        self.assertEqual(len(problems("      - uses: actions/checkout@v4\n")), 1)

    def test_with_block_but_no_key_fails(self):
        self.assertEqual(
            len(problems(f"      - uses: {SHA}\n        with:\n          fetch-depth: 0\n")), 1
        )

    def test_empty_with_fails(self):
        self.assertEqual(len(problems(f"      - uses: {SHA}\n        with: {{}}\n")), 1)

    def test_true_without_comment_fails(self):
        for value in ("true", '"true"', "'True'"):
            with self.subTest(value=value):
                step = f"      - uses: {SHA}\n        with:\n          persist-credentials: {value}\n"
                self.assertEqual(len(problems(step)), 1)

    def test_expression_fails(self):
        step = f"      - uses: {SHA}\n        with:\n          persist-credentials: ${{{{ inputs.x }}}}\n"
        self.assertEqual(len(problems(step)), 1)

    def test_false_passes_as_boolean_or_string(self):
        for value in ("false", "False", '"false"', "'false'"):
            with self.subTest(value=value):
                step = f"      - uses: {SHA}\n        with:\n          persist-credentials: {value}\n"
                self.assertEqual(problems(step), [])

    def test_false_with_other_keys_and_after_them_passes(self):
        step = (
            f"      - uses: {SHA}\n        with:\n          fetch-depth: 0\n"
            "          persist-credentials: false\n          sparse-checkout: x\n"
        )
        self.assertEqual(problems(step), [])

    def test_name_first_step_form_passes(self):
        step = f"      - name: Get\n        uses: {SHA}\n        with:\n          persist-credentials: false\n"
        self.assertEqual(problems(step), [])

    def test_duplicate_key_with_one_true_fails(self):
        step = (
            f"      - uses: {SHA}\n        with:\n          persist-credentials: false\n"
            "          persist-credentials: true\n"
        )
        # PyYAML composes duplicates without error; the checker must not pick one.
        self.assertEqual(len(problems(step)), 1)

    def test_reason_comment_above_passes(self):
        step = (
            "      # checkout-token: this job pushes the docs branch with the stored token\n"
            f"      - uses: {SHA}\n"
        )
        self.assertEqual(problems(step), [])

    def test_reason_comment_inside_step_passes(self):
        step = (
            f"      - uses: {SHA}\n        with:\n"
            "          # checkout-token: the next step runs git push with it\n"
            "          persist-credentials: true\n"
        )
        self.assertEqual(problems(step), [])

    def test_marker_without_reason_fails(self):
        self.assertEqual(len(problems(f"      # checkout-token:\n      - uses: {SHA}\n")), 1)
        self.assertEqual(len(problems(f"      # checkout-token: yes\n      - uses: {SHA}\n")), 1)

    def test_reason_for_another_step_does_not_cover_this_one(self):
        steps = (
            "      # checkout-token: this job pushes the docs branch with it\n"
            f"      - uses: {SHA}\n",
            f"      - uses: {SHA}\n",
        )
        out = problems(*steps)
        self.assertEqual(len(out), 1)
        self.assertIn("t.yml:9", out[0])

    def test_reason_for_the_next_step_does_not_cover_this_one(self):
        steps = (
            f"      - uses: {SHA}\n        with:\n          path: x\n",
            "      # checkout-token: this other step pushes the docs branch\n"
            f"      - uses: {SHA}\n",
        )
        out = problems(*steps)
        self.assertEqual(len(out), 1)
        self.assertIn("t.yml:7", out[0])

    def test_block_scalar_end_does_not_reach_the_next_steps_comment(self):
        steps = (
            f"      - uses: {SHA}\n        with:\n          path: |\n            x\n",
            "      # checkout-token: this other step pushes the docs branch\n"
            f"      - uses: {SHA}\n",
        )
        out = problems(*steps)
        self.assertEqual(len(out), 1)
        self.assertIn("t.yml:7", out[0])

    def test_marker_ending_a_run_block_does_not_cover_the_next_step(self):
        steps = (
            "      - run: |\n          echo hi\n"
            "          # checkout-token: this other step pushes the docs branch\n",
            f"      - uses: {SHA}\n",
        )
        out = problems(*steps)
        self.assertEqual(len(out), 1)
        self.assertIn("t.yml:10", out[0])

    def test_trailing_comment_of_the_previous_step_does_not_cover_the_next(self):
        steps = (
            "      - run: echo hi\n"
            "        # checkout-token: this other step pushes the docs branch\n",
            f"      - uses: {SHA}\n",
        )
        out = problems(*steps)
        self.assertEqual(len(out), 1)

    def test_action_name_is_case_insensitive(self):
        self.assertEqual(len(problems("      - uses: Actions/Checkout@v4\n")), 1)

    def test_reason_after_blank_line_above_does_not_count(self):
        step = f"      # checkout-token: this job pushes the docs branch\n\n      - uses: {SHA}\n"
        self.assertEqual(len(problems(step)), 1)

    def test_non_checkout_steps_are_ignored(self):
        steps = (
            "      - uses: actions/setup-node@abc # v4\n        with:\n          node-version: 20\n",
            "      - uses: actions/checkout-helper@abc\n",
            "      - run: echo actions/checkout@v4\n",
            "      - name: x\n        uses: ./local/actions/checkout\n",
        )
        self.assertEqual(problems(*steps), [])

    def test_every_checkout_in_a_job_is_checked(self):
        out = problems(
            f"      - uses: {SHA}\n        with:\n          persist-credentials: false\n",
            f"      - uses: {SHA}\n        with:\n          path: other\n",
        )
        self.assertEqual(len(out), 1)

    def test_invalid_yaml_is_reported(self):
        out = chk.check_text("jobs: [\n", "t.yml")
        self.assertEqual(len(out), 1)
        self.assertIn("not valid YAML", out[0])

    def test_real_repository_passes(self):
        paths = sorted(chk.WORKFLOWS.glob("*.yml"))
        self.assertTrue(paths)
        found = 0
        for path in paths:
            text = path.read_text(encoding="utf-8")
            found += text.count("uses: actions/checkout@")
            self.assertEqual(chk.check_text(text, path.name), [], path.name)
        self.assertGreater(found, 0, "no checkout steps seen: the check would pass vacuously")
        self.assertEqual(chk.main([]), 0)

    def test_main_fails_on_a_bare_checkout_file(self):
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "bad.yml"
            path.write_text(workflow(f"      - uses: {SHA}\n"), encoding="utf-8")
            self.assertEqual(chk.main([str(path)]), 1)


if __name__ == "__main__":
    unittest.main()
