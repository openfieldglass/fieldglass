#!/usr/bin/env python3
"""Check that every format rule's references name an edition and that their links resolve.

    python3 -I tools/rule_links.py              # check the recorded table, links included
    python3 -I tools/rule_links.py --offline    # check the table alone, no network

ADR-0022: every rule a finding can cite carries references, each with a label,
the edition it cites and a link to that edition's section or table. The rule
table is `crates/fieldglass/schema/rules.json`, which
`crates/fieldglass/tests/findings.rs` holds to `fieldglass::rules()`, so this
reads the links without building any Rust.

It fails when:

* the table does not parse, is empty, or lists an id twice;
* a rule has no title or no reference;
* a reference has no label or no edition, or a link that is not `https://`;
* a link does not resolve: the server answers an error, redirects more than
  five times or off `https`, or cannot be reached;
* a link answers 200 with a bot check or interstitial in place of the
  document: the page carries a known challenge marker (Cloudflare, an Altcha
  slider). Such a link is "not verified", which is not the same as resolved, and fails unless
  `ALLOW_UNVERIFIED` records the link with the reason it cannot be checked;
* a link's `#fragment` names an anchor the HTML page does not have. A PDF's
  `#page=N` is not checked past the document resolving.

Each link is fetched once, however many references share it. Nothing here
retries: a link that fails once is reported, so a flaky host shows up rather
than hides.
"""

from __future__ import annotations

import argparse
import http.client
import json
import re
import ssl
import sys
from pathlib import Path
from urllib.parse import urljoin, urlsplit

REPO = Path(__file__).resolve().parent.parent
TABLE = REPO / "crates" / "fieldglass" / "schema" / "rules.json"
MAX_REDIRECTS = 5
TIMEOUT_SECONDS = 30
# The most of a page read to find an anchor in. The pages cited are well under
# a megabyte; a server that sends more is not read to the end.
MAX_BODY_BYTES = 8 * 1024 * 1024
USER_AGENT = "fieldglass-rule-links"

# Text a bot check or interstitial carries and a cited document does not. A
# host that answers 200 with one of these has not shown the document.
CHALLENGE_MARKERS = (
    "Verification in progress",
    "prove you are human",
    'id="challenge-title"',
    "Altcha",
    "Just a moment...",
    "Attention Required! | Cloudflare",
    "cf-browser-verification",
)
# Links that cannot be machine-checked: the challenge marker the page is
# expected to show, and why. A link here is reported as not verified and does
# not fail the run only while its page shows exactly that marker; any other
# answer (a soft 404, a different challenge, a real page that now needs the
# entry removed) fails. Every other unverified link fails too. An entry that no rule cites fails, so the list
# cannot outlive the link.
ALLOW_UNVERIFIED = {
    "https://library.wmo.int/idurl/4/35625": (
        "Verification in progress",
        "the WMO e-Library answers every record, real or not, with a slider bot "
        "check (HTTP 200, text/html), so the record cannot be fetched. WMO's own "
        "page for the Manual on Codes Volume I.2, which serves automated "
        "clients, links this record as the 2025 edition of WMO-No. 306, and "
        "each run checks that it still does (STAND_INS)",
    ),
}
# For an allowed link: a page that vouches for it, and the text that must
# follow the link there. The run fails when the page stops linking it.
STAND_INS = {
    "https://library.wmo.int/idurl/4/35625": (
        "https://community.wmo.int/node/37103",
        ("Volume I.2", "[2025 edition]"),
    ),
}


class Response:
    """What a fetch got: the final status, its content type and the body,
    which is read when an anchor has to be found in it or the page is HTML,
    so a challenge page can be recognized."""

    def __init__(self, status: int, content_type: str = "", body: bytes = b"") -> None:
        self.status = status
        self.content_type = content_type
        self.body = body


def read_capped(resp: object, cap: int = MAX_BODY_BYTES) -> bytes:
    """At most `cap` bytes of a response's body. An anchor past the cap is
    reported missing, which is the safe way to be wrong."""
    return resp.read(cap)  # type: ignore[attr-defined]


def fetch(url: str, want_body: bool) -> Response:
    """GET `url` over HTTPS, following redirects that stay on HTTPS.

    A GET rather than a HEAD, because some hosts refuse HEAD; without
    `want_body` only the status line and headers are read.
    """
    for _ in range(MAX_REDIRECTS + 1):
        parts = urlsplit(url)
        if parts.scheme != "https" or not parts.hostname:
            return Response(0, body=f"not an https URL: {url}".encode())
        # The default context verifies the certificate and the host name;
        # the rule warns about Python before 3.4.3, which did not.
        conn = http.client.HTTPSConnection(  # nosemgrep: python.lang.security.audit.httpsconnection-detected.httpsconnection-detected
            parts.hostname, parts.port, timeout=TIMEOUT_SECONDS, context=ssl.create_default_context()
        )
        try:
            path = parts.path or "/"
            if parts.query:
                path += "?" + parts.query
            conn.request("GET", path, headers={"User-Agent": USER_AGENT})
            resp = conn.getresponse()
            if resp.status in (301, 302, 303, 307, 308):
                location = resp.getheader("Location")
                if not location:
                    return Response(resp.status)
                url = urljoin(url, location)
                continue
            ctype = resp.getheader("Content-Type", "")
            # An HTML page is always read, so a challenge page is recognized.
            read = resp.status == 200 and (want_body or not ctype or "html" in ctype.lower())
            body = read_capped(resp) if read else b""
            return Response(resp.status, ctype, body)
        finally:
            conn.close()
    return Response(0, body=b"too many redirects")


def table_problems(table: object) -> list[str]:
    """What is wrong with the table itself, before any link is fetched."""
    if not isinstance(table, dict) or not isinstance(table.get("rules"), list):
        return ["the table is not an object with a `rules` list"]
    rules = table["rules"]
    if not rules:
        return ["the table lists no rule"]
    out: list[str] = []
    seen: set[str] = set()
    for i, rule in enumerate(rules):
        if not isinstance(rule, dict):
            out.append(f"rule {i}: not an object")
            continue
        rid = rule.get("id")
        if not isinstance(rid, str) or not rid:
            out.append(f"rule {i}: no id")
            continue
        if rid in seen:
            out.append(f"{rid}: listed twice")
        seen.add(rid)
        if not isinstance(rule.get("title"), str) or not rule["title"].strip():
            out.append(f"{rid}: no title")
        refs = rule.get("references")
        if not isinstance(refs, list) or not refs:
            out.append(f"{rid}: no reference")
            continue
        for j, ref in enumerate(refs):
            where = f"{rid} reference {j}"
            if not isinstance(ref, dict):
                out.append(f"{where}: not an object")
                continue
            for key in ("label", "edition", "url"):
                value = ref.get(key)
                if not isinstance(value, str) or not value.strip():
                    out.append(f"{where}: no {key}")
            url = ref.get("url")
            if isinstance(url, str) and url and not url.startswith("https://"):
                out.append(f"{where}: {url} is not an https link")
    return out


def links(table: dict) -> dict[str, list[str]]:
    """Each link in the table, with the rules that cite it."""
    out: dict[str, list[str]] = {}
    for rule in table["rules"]:
        for ref in rule["references"]:
            out.setdefault(ref["url"], []).append(rule["id"])
    return out


def has_anchor(body: bytes, fragment: str) -> bool:
    """Whether an HTML page has an element whose `id` or `name` is `fragment`."""
    text = body.decode("utf-8", errors="replace")
    pattern = r"""\b(?:id|name)\s*=\s*["']""" + re.escape(fragment) + r"""["']"""
    return re.search(pattern, text) is not None


def challenge_markers(resp: Response) -> list[str]:
    """Every challenge marker a 200 answer carries. A page with no content
    type is searched too: it is not known to be a document."""
    ctype = resp.content_type.lower()
    if ctype and "html" not in ctype:
        return []
    text = resp.body.decode("utf-8", errors="replace")
    return [m for m in CHALLENGE_MARKERS if m in text]


def stand_in_problem(url: str, get=fetch) -> str | None:
    """For an allowed link, check the page that vouches for it: it must still
    link `url` next to its edition text. None when it does."""
    page, (volume, edition) = STAND_INS[url]
    try:
        resp = get(page, True)
    except (OSError, http.client.HTTPException) as e:
        return f"{url}: its stand-in page {page} cannot be fetched: {e}"
    if resp.status != 200:
        return f"{url}: its stand-in page {page} answers HTTP {resp.status}"
    if challenge_markers(resp):
        return f"{url}: its stand-in page {page} is a bot check"
    text = resp.body.decode("utf-8", errors="replace")
    # The text must follow the link within its own entry: the window stops at
    # the next link, and `&nbsp;` counts as a space.
    gap = r"(?:&nbsp;|\s)*"
    pattern = re.escape(f'href="{url}"') + r"(?:(?!href=).){0,300}?" + re.escape(volume) + gap + re.escape(edition)
    if re.search(pattern, text, re.DOTALL) is None:
        return f"{url}: {page} no longer links it next to {volume!r} {edition!r}; the edition is unconfirmed"
    return None


def allow_problems(table: dict) -> list[str]:
    """Allow entries for links no rule cites."""
    cited = {url.partition("#")[0] for url in links(table)} | set(links(table))
    return [f"ALLOW_UNVERIFIED lists {u}, which no rule cites" for u in sorted(ALLOW_UNVERIFIED) if u not in cited]


def link_problems(table: dict, get=fetch, notes: list[str] | None = None) -> list[str]:
    """Every link that does not resolve, is not the document, or whose anchor
    is not on its page. A link in `ALLOW_UNVERIFIED` that is not the document
    goes to `notes` instead."""
    out: list[str] = []
    for url, cited_by in sorted(links(table).items()):
        base, _, fragment = url.partition("#")
        check_anchor = bool(fragment) and not fragment.startswith("page=")
        try:
            resp = get(base, check_anchor)
        except (OSError, http.client.HTTPException) as e:
            out.append(f"{url} ({', '.join(cited_by)}): {e}")
            continue
        if resp.status != 200:
            detail = resp.body.decode(errors="replace") if resp.status == 0 else f"HTTP {resp.status}"
            out.append(f"{url} ({', '.join(cited_by)}): {detail}")
            continue
        markers = challenge_markers(resp)
        marker = markers[0] if markers else None
        allowed = ALLOW_UNVERIFIED.get(url) or ALLOW_UNVERIFIED.get(base)
        where = f"{url} ({', '.join(cited_by)})"
        if allowed:
            expected, reason = allowed
            if expected not in markers:
                seen = f"a different challenge ({marker!r})" if marker else "no challenge marker"
                out.append(f"{where}: allowed as not verified for {expected!r}, but the page shows {seen}; check it by hand")
                continue
            problem = stand_in_problem(url if url in STAND_INS else base, get) if (url in STAND_INS or base in STAND_INS) else None
            if problem:
                out.append(f"{where}: {problem}")
            elif notes is not None:
                notes.append(f"{where}: not verified ({expected!r}). Allowed: {reason}")
            continue
        if marker:
            out.append(f"{where}: not verified, a bot check or interstitial page ({marker!r}), not the document")
            continue
        if check_anchor and "html" in resp.content_type and not has_anchor(resp.body, fragment):
            out.append(f"{url} ({', '.join(cited_by)}): no anchor #{fragment} on the page")
    return out


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--table", type=Path, default=TABLE)
    parser.add_argument("--offline", action="store_true", help="check the table, not the links")
    args = parser.parse_args(argv)
    try:
        table = json.loads(args.table.read_text(encoding="utf-8"))
    except (OSError, ValueError) as e:
        print(f"rule links: cannot read {args.table}: {e}", file=sys.stderr)
        return 1
    problems = table_problems(table)
    notes: list[str] = []
    if not problems:
        problems = allow_problems(table)
    if not problems and not args.offline:
        problems = link_problems(table, notes=notes)
    for n in notes:
        print(f"rule links: NOT VERIFIED (allowed) {n}", file=sys.stderr)
    for p in problems:
        print(f"rule links: {p}", file=sys.stderr)
    if problems:
        return 1
    count = sum(len(r["references"]) for r in table["rules"])
    tail = f" ({len(notes)} link(s) not verified, allowed)" if notes else ""
    print(f"rule links: {len(table['rules'])} rules, {count} references pass{tail}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
