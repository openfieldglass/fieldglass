#!/usr/bin/env python3
"""Tests for `tools/rule_links.py`, with no network: links are answered by a
fake fetch, so each failure the checker names is shown failing.

    python3 -I tools/test_rule_links.py
"""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from unittest import mock
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import rule_links  # noqa: E402


def table(*rules: dict) -> dict:
    return {"rules": list(rules)}


def rule(rid: str = "tiff.ifd.chain", refs: list[dict] | None = None, title: str = "t") -> dict:
    if refs is None:
        refs = [ref()]
    return {"id": rid, "title": title, "references": refs}


def ref(url: str = "https://example.org/spec.html#sec", edition: str = "1.0", label: str = "Spec") -> dict:
    return {"label": label, "edition": edition, "url": url}


class FakeFetch:
    """Answers each base URL from a map; records what it was asked."""

    def __init__(self, answers: dict[str, rule_links.Response]) -> None:
        self.answers = answers
        self.asked: list[str] = []

    def __call__(self, url: str, want_body: bool) -> rule_links.Response:
        self.asked.append(url)
        if url not in self.answers:
            raise OSError(f"unreachable: {url}")
        return self.answers[url]


PAGE = rule_links.Response(200, "text/html; charset=utf-8", b'<h2 id="sec">Section</h2>')


class TableTests(unittest.TestCase):
    def test_a_good_table_passes(self) -> None:
        self.assertEqual(rule_links.table_problems(table(rule())), [])

    def test_an_empty_table_fails(self) -> None:
        self.assertTrue(rule_links.table_problems(table()))
        self.assertTrue(rule_links.table_problems({}))

    def test_an_id_listed_twice_fails(self) -> None:
        problems = rule_links.table_problems(table(rule(), rule()))
        self.assertTrue(any("listed twice" in p for p in problems), problems)

    def test_a_rule_without_a_reference_fails(self) -> None:
        problems = rule_links.table_problems(table(rule(refs=[])))
        self.assertTrue(any("no reference" in p for p in problems), problems)

    def test_a_reference_without_an_edition_fails(self) -> None:
        problems = rule_links.table_problems(table(rule(refs=[ref(edition=" ")])))
        self.assertTrue(any("no edition" in p for p in problems), problems)

    def test_a_reference_without_a_label_fails(self) -> None:
        problems = rule_links.table_problems(table(rule(refs=[ref(label="")])))
        self.assertTrue(any("no label" in p for p in problems), problems)

    def test_a_plain_http_link_fails(self) -> None:
        problems = rule_links.table_problems(table(rule(refs=[ref(url="http://example.org/")])))
        self.assertTrue(any("not an https link" in p for p in problems), problems)

    def test_a_rule_without_a_title_fails(self) -> None:
        problems = rule_links.table_problems(table(rule(title="")))
        self.assertTrue(any("no title" in p for p in problems), problems)


class LinkTests(unittest.TestCase):
    def test_a_resolving_link_with_its_anchor_passes(self) -> None:
        fake = FakeFetch({"https://example.org/spec.html": PAGE})
        self.assertEqual(rule_links.link_problems(table(rule()), fake), [])

    def test_a_link_shared_by_two_rules_is_fetched_once(self) -> None:
        fake = FakeFetch({"https://example.org/spec.html": PAGE})
        rule_links.link_problems(table(rule("a.b"), rule("a.c")), fake)
        self.assertEqual(fake.asked, ["https://example.org/spec.html"])

    def test_an_error_status_fails_and_names_the_rule(self) -> None:
        fake = FakeFetch({"https://example.org/spec.html": rule_links.Response(404)})
        problems = rule_links.link_problems(table(rule()), fake)
        self.assertEqual(len(problems), 1)
        self.assertIn("HTTP 404", problems[0])
        self.assertIn("tiff.ifd.chain", problems[0])

    def test_an_unreachable_host_fails(self) -> None:
        problems = rule_links.link_problems(table(rule()), FakeFetch({}))
        self.assertTrue(problems and "unreachable" in problems[0], problems)

    def test_a_missing_anchor_fails(self) -> None:
        page = rule_links.Response(200, "text/html", b'<h2 id="other">x</h2>')
        fake = FakeFetch({"https://example.org/spec.html": page})
        problems = rule_links.link_problems(table(rule()), fake)
        self.assertTrue(problems and "no anchor #sec" in problems[0], problems)

    def test_a_pdf_page_fragment_is_not_looked_for(self) -> None:
        pdf = rule_links.Response(200, "application/pdf")
        fake = FakeFetch({"https://example.org/spec.pdf": pdf})
        t = table(rule(refs=[ref(url="https://example.org/spec.pdf#page=14")]))
        self.assertEqual(rule_links.link_problems(t, fake), [])

    def test_a_redirect_off_https_is_reported(self) -> None:
        fake = FakeFetch({"https://example.org/spec.html": rule_links.Response(0, body=b"not an https URL: http://x/")})
        problems = rule_links.link_problems(table(rule()), fake)
        self.assertTrue(problems and "not an https URL" in problems[0], problems)


# The WMO e-Library's answer to any record, recorded 2026-12-17 (trimmed).
WMO_CHALLENGE = rule_links.Response(
    200,
    "text/html; charset=UTF-8",
    b'<html><head><title>WMO e-Library</title></head><body><h1 id="challenge-title"></h1>'
    b'<script>en: {title: "Verification in progress", text: "Please complete the slider '
    b'below to prove you are human."}; Altcha</script></body></html>',
)
WMO = "https://library.wmo.int/idurl/4/35625"


STAND_IN = rule_links.STAND_INS[WMO][0]
# Trimmed from the page recorded 2026-12-17.
STAND_IN_PAGE = (
    b'<h3>Download from the WMO library</h3><p><a href="https://library.wmo.int/idurl/4/35625">'
    b"<em>Manual on Codes</em></a><span>&nbsp;(WMO-No. 306),&nbsp;Volume I.2 &nbsp;[2025 edition]</span></p>"
)


class ChallengeTests(unittest.TestCase):
    def test_a_challenge_page_is_not_verified(self) -> None:
        fake = FakeFetch({"https://example.org/spec.html": WMO_CHALLENGE})
        problems = rule_links.link_problems(table(rule(refs=[ref(url="https://example.org/spec.html")])), fake)
        self.assertTrue(problems and "not verified" in problems[0] and "bot check" in problems[0], problems)

    def test_a_challenge_page_fails_even_with_a_matching_anchor(self) -> None:
        page = rule_links.Response(200, "text/html", b'Verification in progress <h2 id="sec">x</h2>')
        fake = FakeFetch({"https://example.org/spec.html": page})
        self.assertTrue(rule_links.link_problems(table(rule()), fake))

    def test_a_challenge_page_with_no_content_type_is_not_verified(self) -> None:
        page = rule_links.Response(200, "", b"Verification in progress")
        fake = FakeFetch({"https://example.org/spec.html": page})
        self.assertTrue(rule_links.link_problems(table(rule()), fake))

    def test_a_pdf_is_not_searched_for_markers(self) -> None:
        pdf = rule_links.Response(200, "application/pdf", b"Verification in progress")
        fake = FakeFetch({"https://example.org/spec.pdf": pdf})
        t = table(rule(refs=[ref(url="https://example.org/spec.pdf")]))
        self.assertEqual(rule_links.link_problems(t, fake), [])

    def test_an_allowed_link_with_a_soft_404_fails(self) -> None:
        page = rule_links.Response(200, "text/html", b"<h1>Record not found</h1>")
        problems = rule_links.link_problems(table(rule(refs=[ref(url=WMO)])), FakeFetch({WMO: page}), [])
        self.assertTrue(problems and "no challenge marker" in problems[0], problems)

    def test_an_allowed_link_with_a_different_challenge_fails(self) -> None:
        page = rule_links.Response(200, "text/html", b"<title>Just a moment...</title>")
        problems = rule_links.link_problems(table(rule(refs=[ref(url=WMO)])), FakeFetch({WMO: page}), [])
        self.assertTrue(problems and "different challenge" in problems[0], problems)

    def test_an_allowed_link_with_no_content_type_fails(self) -> None:
        page = rule_links.Response(200, "", b"")
        problems = rule_links.link_problems(table(rule(refs=[ref(url=WMO)])), FakeFetch({WMO: page}), [])
        self.assertTrue(problems, problems)

    def test_an_allowed_link_is_reported_not_failed(self) -> None:
        fake = FakeFetch({WMO: WMO_CHALLENGE, "https://community.wmo.int/node/37103": rule_links.Response(200, "text/html", STAND_IN_PAGE)})
        notes: list[str] = []
        problems = rule_links.link_problems(table(rule(refs=[ref(url=WMO)])), fake, notes)
        self.assertEqual(problems, [])
        self.assertEqual(len(notes), 1)
        self.assertIn("not verified", notes[0])
        self.assertIn("35625", notes[0])

    def test_an_allowed_link_does_not_hide_a_dead_one(self) -> None:
        fake = FakeFetch({WMO: rule_links.Response(404)})
        problems = rule_links.link_problems(table(rule(refs=[ref(url=WMO)])), fake, [])
        self.assertTrue(problems and "HTTP 404" in problems[0], problems)

    def test_an_allow_entry_no_rule_cites_fails(self) -> None:
        self.assertTrue(rule_links.allow_problems(table(rule())))
        self.assertEqual(rule_links.allow_problems(table(rule(refs=[ref(url=WMO)]))), [])

    def test_the_recorded_table_cites_every_allowed_link(self) -> None:
        recorded = json.loads(rule_links.TABLE.read_text(encoding="utf-8"))
        self.assertEqual(rule_links.allow_problems(recorded), [])


class StandInTests(unittest.TestCase):
    def check(self, page: rule_links.Response) -> list[str]:
        fake = FakeFetch({WMO: WMO_CHALLENGE, STAND_IN: page})
        return rule_links.link_problems(table(rule(refs=[ref(url=WMO)])), fake, [])

    def test_a_page_that_still_links_the_record_confirms_it(self) -> None:
        self.assertEqual(self.check(rule_links.Response(200, "text/html", STAND_IN_PAGE)), [])

    def test_the_link_gone_fails(self) -> None:
        page = STAND_IN_PAGE.replace(b"idurl/4/35625", b"idurl/4/99999")
        problems = self.check(rule_links.Response(200, "text/html", page))
        self.assertTrue(problems and "no longer links" in problems[0], problems)

    def test_the_edition_changed_fails(self) -> None:
        page = STAND_IN_PAGE.replace(b"2025", b"2023")
        problems = self.check(rule_links.Response(200, "text/html", page))
        self.assertTrue(problems and "no longer links" in problems[0], problems)

    def test_an_unreachable_or_erroring_stand_in_fails(self) -> None:
        self.assertTrue(self.check(rule_links.Response(404)))
        fake = FakeFetch({WMO: WMO_CHALLENGE})
        self.assertTrue(rule_links.link_problems(table(rule(refs=[ref(url=WMO)])), fake, []))

    def test_a_stand_in_that_is_a_challenge_fails(self) -> None:
        self.assertTrue(self.check(rule_links.Response(200, "text/html", WMO_CHALLENGE.body)))

    def test_a_page_with_several_markers_matches_whatever_their_order(self) -> None:
        # The entry's marker is not the first one the page carries.
        page = rule_links.Response(200, "text/html", b"Verification in progress Altcha")
        fake = FakeFetch({WMO: page, STAND_IN: rule_links.Response(200, "text/html", STAND_IN_PAGE)})
        entry = ("Altcha", rule_links.ALLOW_UNVERIFIED[WMO][1])
        with mock.patch.dict(rule_links.ALLOW_UNVERIFIED, {WMO: entry}):
            self.assertEqual(rule_links.link_problems(table(rule(refs=[ref(url=WMO)])), fake, []), [])

    def test_the_edition_far_after_the_link_fails(self) -> None:
        page = STAND_IN_PAGE.replace(b"<em>Manual", b"<em>" + b"x" * 400 + b"Manual")
        problems = self.check(rule_links.Response(200, "text/html", page))
        self.assertTrue(problems and "no longer links" in problems[0], problems)

    def test_a_neighbouring_entrys_edition_does_not_count(self) -> None:
        page = STAND_IN_PAGE.replace(b"Volume I.2 &nbsp;[2025 edition]", b"") + (
            b'<p><a href="https://example.org/other">x</a> Volume I.2 &nbsp;[2025 edition]</p>'
        )
        problems = self.check(rule_links.Response(200, "text/html", page))
        self.assertTrue(problems and "no longer links" in problems[0], problems)

    def test_the_volume_changed_fails(self) -> None:
        page = STAND_IN_PAGE.replace(b"Volume I.2", b"Volume I.1")
        problems = self.check(rule_links.Response(200, "text/html", page))
        self.assertTrue(problems and "no longer links" in problems[0], problems)


class FetchTests(unittest.TestCase):
    """`fetch` itself, over a fake connection, so what it reads is shown."""

    def run_fetch(self, ctype: str, want_body: bool) -> rule_links.Response:
        import io

        class Resp:
            status = 200

            def __init__(self) -> None:
                self.body = io.BytesIO(b"Verification in progress")

            def getheader(self, name: str, default: str = "") -> str:
                return ctype if name == "Content-Type" else default

            def read(self, n: int) -> bytes:
                return self.body.read(n)

        class Conn:
            def __init__(self, *a: object, **k: object) -> None:
                pass

            def request(self, *a: object, **k: object) -> None:
                pass

            def getresponse(self) -> Resp:
                return Resp()

            def close(self) -> None:
                pass

        real = rule_links.http.client.HTTPSConnection
        rule_links.http.client.HTTPSConnection = Conn  # type: ignore[misc]
        try:
            return rule_links.fetch("https://example.org/x", want_body)
        finally:
            rule_links.http.client.HTTPSConnection = real  # type: ignore[misc]

    def test_an_html_body_is_read_without_an_anchor_to_find(self) -> None:
        self.assertEqual(self.run_fetch("text/html; charset=UTF-8", False).body, b"Verification in progress")

    def test_a_body_with_no_content_type_is_read(self) -> None:
        self.assertEqual(self.run_fetch("", False).body, b"Verification in progress")

    def test_a_pdf_body_is_not_read_without_an_anchor_to_find(self) -> None:
        self.assertEqual(self.run_fetch("application/pdf", False).body, b"")


class MainTests(unittest.TestCase):
    def test_a_body_is_read_only_up_to_the_cap(self) -> None:
        import io

        body = io.BytesIO(b"x" * 100)
        self.assertEqual(rule_links.read_capped(body, cap=10), b"x" * 10)
        self.assertEqual(body.tell(), 10)

    def test_the_recorded_table_passes_offline(self) -> None:
        self.assertEqual(rule_links.main(["--offline"]), 0)

    def test_a_broken_table_fails_offline(self) -> None:
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "rules.json"
            path.write_text(json.dumps(table(rule(refs=[ref(edition="")]))), encoding="utf-8")
            self.assertEqual(rule_links.main(["--offline", "--table", str(path)]), 1)


if __name__ == "__main__":
    unittest.main()
