#!/usr/bin/env python3
"""Build the GRIB2 validator fixtures (#2004): one file per rule the reader
checks, each a committed message with one statement changed.

Every fixture is a copy of a committed, eccodes-written fixture with octets
changed by hand, because no encoder writes these faults. The edits are listed
in `FIXTURES` below, each with the rule it breaks. The bases:

- `rotated_latlon_surface.grib2`: one field, no bitmap, a constant field
  (simple packing, 0 bits per value). Sections at 0, 16, 37, 121, 155, 176,
  182, 187.
- `reduced_latlon_10deg.grib2`: one field on a reduced lat/lon grid (a `PL`
  list), with a bitmap and 16-bit simple packing. Sections at 0, 16, 37, 147,
  181, 202, 260, 1009.
- `ieee32_regular_latlon.grib2`: IEEE packing (template 5.4). §5 at 160.
- `healpix_n4_ring.grib2`: HEALPix (template 3.150).
- `png_eta_lambert.grib2`: PNG packing (template 5.41).
- `multi_field_bitmap_254.grib2`: one message of three fields (FM 92 code form
  Note 4). Field 2 begins with §4 at 195.
- `complex_regular_latlon.grib2`: complex packing (template 5.2), no bitmap.
  Sections at 0, 16, 37, 54, 126, 160, 207, 213, 1095.
- `multi_field_repeat_4_7.grib2`: one message of two fields, the second a
  repeat of §4 to §7. Field 2's §4 at 199, §5 at 233, §6 at 254.

`first_field_base.grib2` is no fault: it is `bitmap_previous_missing.grib2`
before the edit, which eccodes refuses, kept so its sections can be read off
eccodes' dump.

Next to each fixture the script writes what the pinned eccodes CLI
(`/usr/bin/grib_dump`, 2.34.1) makes of it: `<name>.grib_dump_O.txt`, the
`grib_dump -O` output (octet offsets per key) with its exit status, which the
tests read for where each section and key sits, and the same for the unedited
bases R, P, I, H, G and F as `base_<name>.grib_dump_O.txt`.

Usage:  python3 tools/build_grib2_validator_fixtures.py
"""

from __future__ import annotations

import pathlib
import struct
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
FIXTURES = ROOT / "crates/fieldglass-grib2/tests/fixtures"
OUT = FIXTURES.parent / "validator_fixtures"
GRIB_DUMP = "/usr/bin/grib_dump"
PINNED = "2.34.1"


def base(name: str) -> bytearray:
    return bytearray((FIXTURES / name).read_bytes())


def put(buf: bytearray, at: int, data: bytes) -> bytearray:
    """`buf` with `data` written at byte `at` (counted from 0)."""
    buf[at : at + len(data)] = data
    return buf


def u32(v: int) -> bytes:
    return struct.pack(">I", v)


def u16(v: int) -> bytes:
    return struct.pack(">H", v)


def u64(v: int) -> bytes:
    return struct.pack(">Q", v)


def first_field(name: str) -> bytearray:
    """The first field of a multi-field message, as a message of its own:
    §0 to the first §7, then `7777`, with §0's total length set to match."""
    b = base(name)
    total = struct.unpack(">Q", b[8:16])[0]
    o = 16
    seen7 = False
    while o < total - 4 and not seen7:
        length, number = struct.unpack(">IB", b[o : o + 5])
        o += length
        seen7 = number == 7
    out = bytearray(b[:o]) + b"7777"
    return put(out, 8, u64(len(out)))


R = "rotated_latlon_surface.grib2"
P = "reduced_latlon_10deg.grib2"
I = "ieee32_regular_latlon.grib2"
M = "multi_field_bitmap_254.grib2"
H = "healpix_n4_ring.grib2"
F = "multi_field_repeat_4_7.grib2"
G = "png_eta_lambert.grib2"
C = "complex_regular_latlon.grib2"


def section_at(buf: bytes, number: int) -> int:
    """Where the first section numbered `number` starts in a one-field
    message."""
    o = 16
    while o < len(buf) - 4:
        length, n = struct.unpack(">IB", buf[o : o + 5])
        if n == number:
            return o
        o += length
    raise ValueError(f"no section {number}")


def fixtures() -> dict[str, bytes]:
    r = lambda: base(R)  # noqa: E731
    p = lambda: base(P)  # noqa: E731
    out: dict[str, bytes] = {}

    # grib2.message.length: §0 octets 9-16 state 19, less than §0 and §8.
    out["total_length_too_small"] = put(r(), 8, u64(19))
    # grib2.message.length: §0 states 1000 bytes; the file holds 191.
    out["total_length_past_end"] = put(r(), 8, u64(1000))
    # grib2.message.end-marker: the last four octets are `7778`.
    out["end_marker_missing"] = put(r(), 187, b"7778")
    # grib2.section.length: §3 states 0x7fff octets, past the message.
    out["section_length_past_message"] = put(r(), 37, u32(0x7FFF))
    # grib2.section.order: §4's number (octet 5) reads 9.
    out["section_order"] = put(r(), 121 + 4, bytes([9]))
    # grib2.section.repeat: field 2 begins with a section numbered 5 where
    # FM 92 lets a repeat begin only at §2, §3 or §4.
    out["repeat_begins_at_5"] = put(base(M), 195 + 4, bytes([5]))
    # grib2.template.number: three copies of R, the first with §3 template
    # 7, the second with §4 template 17 and the third with §5 template 6,
    # each reserved in Code Tables 3.1, 4.0 and 5.0 (version 37), in a
    # message stating master tables version 4.
    out["templates_reserved"] = (
        put(r(), 37 + 12, u16(7)) + put(r(), 121 + 7, u16(17)) + put(r(), 155 + 9, u16(6))
    )
    # grib2.code-table.value: IEEE precision (§5 octet 12, Code Table 5.7)
    # 4, which version 37 reserves, in a message stating tables version 5.
    out["code_table_reserved"] = put(base(I), 160 + 11, bytes([4]))
    # grib2.grid.point-count: §3 octets 7-10 state 495 points of a 31 x 16
    # grid.
    out["point_count"] = put(r(), 37 + 6, u32(495))
    # grib2.grid.pl-sum: §3 states 409 points; the PL list sums to 410.
    out["pl_sum"] = put(p(), 37 + 6, u32(409))
    # grib2.bitmap.length: §6 is cut from 58 octets to 57 and §7 starts one
    # octet earlier: the bitmap holds 408 bits for 410 points.
    b = p()
    short = b[:202] + u32(57) + b[206:259] + b[260:]
    short = put(bytearray(short), 8, u64(len(short)))
    out["bitmap_short"] = short
    # grib2.bitmap.previous: field 1 of M with its bitmap indicator (§6
    # octet 6) 254, "a bit map previously defined in the same message
    # applies", where no bitmap was defined before it.
    out["bitmap_previous_missing"] = put(first_field(M), 164 + 5, bytes([254]))
    # grib2.data.values: §5 bits per value (octet 20) 24 rather than 16, so
    # §7's 744 octets hold 248 values where the bitmap sets 372.
    out["data_short"] = put(p(), 181 + 19, bytes([24]))
    # grib2.data.count: §5 octets 6-9 state 400 values; the bitmap sets 372.
    out["values_count_bitmap"] = put(p(), 181 + 5, u32(400))
    # grib2.data.count: §5 states 495 values; no bitmap applies and §3
    # states 496 points.
    out["values_count_no_bitmap"] = put(r(), 155 + 5, u32(495))
    # grib2.section.length, read as written: §7 states 9 octets, so it runs
    # over the `7777` of §8.
    out["data_section_over_end"] = put(r(), 182, u32(9))
    # fieldglass.grib2.outside-message: 14 bytes of a bulletin header before the
    # message and 3 after it.
    out["outside_message"] = b"\x01\r\r\n123\r\r\nHT\r\n" + r() + b"\0\0\0"
    # The validating scan: a good message, one whose §4 is numbered 9 but
    # whose length and `7777` delimit it, then a good one; and a good
    # message, one whose length runs past the file's end, so the scan
    # searches for the next `GRIB`, then a good one.
    out["resume_after_delimited"] = r() + put(r(), 121 + 4, bytes([9])) + r()
    out["resume_by_search"] = r() + put(r(), 8, u64(10_000)) + r()
    # grib2.message.edition: §0 octet 8 states edition 3. A GRIB2 reader
    # finds no edition-2 message, and the indicator's own check refuses it.
    out["edition_3"] = put(r(), 7, bytes([3]))
    # fieldglass.grib2.point-limit: §3 states a 10000 x 10000 grid of
    # 100,000,000 points, past the 67,108,864 a field may hold.
    out["point_limit"] = put(
        put(put(r(), 37 + 6, u32(100_000_000)), 37 + 30, u32(10_000)), 37 + 34, u32(10_000)
    )
    # The issue's file (#2267): R with Ni and Nj (§3 octets 31-38) 8192 and
    # both point counts (§3 octets 7-10, §5 octets 6-9) 67,108,864, a
    # constant field of the most points a field may hold in 191 bytes, eight
    # times. Validation checks each without filling in its values, so it
    # never reaches the budget.
    big = put(
        put(put(put(r(), 37 + 6, u32(67_108_864)), 37 + 30, u32(8192)), 37 + 34, u32(8192)),
        155 + 5,
        u32(67_108_864),
    )
    out["validation_budget"] = big * 8
    # fieldglass.grib2.validation-budget: C, complex packing, with Ni and Nj
    # 8192 and both point counts 67,108,864, in 67,108,864 groups of one
    # point and width 0 (§5 octets 32-47: 67,108,864 groups, width reference
    # and width bits 0, length reference 1, increment 1, last group 1 long,
    # length bits 0) whose references take 0 bits (§5 octet 20). No group
    # table takes a byte, and §7 is one octet, 0, that nothing reads. Each
    # 223-byte message decodes to 67,108,864 values, and a check of its
    # groups steps through all 67,108,864 of them (#2314). Eight of them,
    # 1,784 bytes, state 536,870,912 points; validation checks the first and
    # stops at the second.
    c = base(C)
    group = u32(67_108_864) + bytes([0, 0]) + u32(1) + bytes([1]) + u32(1) + bytes([0])
    c = put(put(put(c, 54 + 6, u32(67_108_864)), 54 + 30, u32(8192)), 54 + 34, u32(8192))
    c = put(put(put(c, 160 + 5, u32(67_108_864)), 160 + 19, bytes([0])), 160 + 31, group)
    decoded = c[:213] + u32(6) + bytes([7, 0]) + b"7777"
    decoded = put(bytearray(decoded), 8, u64(len(decoded)))
    out["validation_budget_decoded"] = decoded * 8
    # The budget reached without decoding anything: the same message with §3
    # stating a 10000 x 10000 grid of 100,000,000 points, past the
    # 67,108,864 a field may hold. Two of them, 446 bytes: each is refused
    # before its values are read and counted at the cap, which its
    # 67,108,864 groups reach too, so validation stops at the second. What the conformance suite runs, so no host has to
    # decode 1 GiB.
    over = put(
        put(put(bytearray(decoded), 54 + 6, u32(100_000_000)), 54 + 30, u32(10_000)),
        54 + 34,
        u32(10_000),
    )
    out["validation_budget_refused"] = over * 2
    # grib2.section.other: HEALPix (template 3.150) Nside (§3 octets 32-35)
    # 0, which is no grid.
    h = base(H)
    out["template_value"] = put(h, section_at(h, 3) + 31, u32(0))
    # grib2.data.other: PNG packing (template 5.41) whose §7 does not start
    # with the PNG signature.
    g = base(G)
    out["data_packing"] = put(g, section_at(g, 7) + 5, b"XPNG")
    # A HEALPix grid this build does not place, between two messages it reads
    # (#2266, #2279): H with
    # its ordering (§3 octet 41, Code Table 3.12) 200, which the table
    # reserves for local use, so the file may be valid. Around it, a message
    # with a stale §5 count (repaired on open) and one whose point count is
    # not Ni x Nj (refused at decode), so the test sees both were read.
    h = base(H)
    out["unread_between"] = (
        put(r(), 155 + 5, u32(495))
        + put(h, section_at(h, 3) + 40, bytes([200]))
        + put(r(), 37 + 6, u32(495))
    )
    # grib2.section.length: §1 states 3 octets, fewer than its 5-octet
    # header (#2268).
    out["section_1_length_short"] = put(r(), 16, u32(3))
    # grib2.section.repeat: F cut after field 2's §5, then `7777`, with §0's
    # length set to the 258 bytes left, so field 2 reaches §8 where its §6
    # belongs; then R, the next message read (#2268).
    f = base(F)
    cut = bytearray(f[:254]) + b"7777"
    out["repeat_cut_short"] = put(cut, 8, u64(len(cut))) + r()
    # Not a faulty file: the first field of M as a message of its own, before
    # its bitmap indicator is changed, so eccodes can say where its sections
    # are.
    out["first_field_base"] = first_field(M)
    return out


def dump(path: pathlib.Path) -> str:
    """What `grib_dump -O` (2.34.1) says of the file, and its exit status."""
    run = subprocess.run(
        [GRIB_DUMP, "-O", path.name],
        cwd=path.parent,
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    # Trailing spaces stripped, as the repository's hooks strip them.
    text = "".join(line.rstrip() + "\n" for line in (run.stdout + run.stderr).splitlines())
    return f"# grib_dump -O {path.name} (eccodes {PINNED}), exit {run.returncode}\n" + text


def main() -> int:
    version = subprocess.run(
        [GRIB_DUMP, "-V"], capture_output=True, text=True, encoding="utf-8", check=False
    ).stdout
    if PINNED not in version:
        print(f"{GRIB_DUMP} is not eccodes {PINNED}: {version.strip()}", file=sys.stderr)
        return 1
    OUT.mkdir(exist_ok=True)
    for name, data in fixtures().items():
        path = OUT / f"{name}.grib2"
        path.write_bytes(bytes(data))
        (OUT / f"{name}.grib_dump_O.txt").write_text(dump(path), encoding="utf-8")
        print(f"wrote {path.relative_to(ROOT)} ({len(data)} bytes)")
    # The unedited bases' dumps, for where the sections of a fixture eccodes
    # refuses sit: an edit changes no section's place.
    for name in (R, P, I, H, G, F):
        stem = name.removesuffix(".grib2")
        (OUT / f"base_{stem}.grib_dump_O.txt").write_text(
            dump(FIXTURES / name), encoding="utf-8"
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
