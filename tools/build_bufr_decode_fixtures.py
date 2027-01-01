#!/usr/bin/env python3
"""Build the BUFR decoder's fixtures and their value oracles (#1995).

Every file written here is read by `crates/fieldglass-bufr/tests/decode.rs`.

The value oracle of a file, `<name>.values.json`, holds each message's
subsets as eccodes flattens them with `bufr_dump -jf`: one `[code, value]`
pair per entry, in order, a delayed replication factor included and a new
reference value 2 03 defines left out. A value is a number, a text, or
`null` for missing.

Two eccodes builds are used, and the oracle says which one each message's
values come from:

  * 2.34.1, the command line tools on the PATH, the version the repository
    pins. It is the oracle for the real fixtures, `dwd_temp.bufr` and
    `ecmwf_tc_tracks.bufr`, which #1994 committed.
  * 2.48.0, the `eccodes` wheel from PyPI (`eccodeslib`, which ships its own
    `bufr_dump`). It encodes the hand-built messages it can, and is the
    value oracle for them, because eccodes fixed bugs in exactly these
    cases after 2.34.1: ECC-971 and ECC-2153 (fixed and nested replication,
    an empty inner one; 2.45), ECC-2189 (2 01 and 2 02 cancelled, and a
    missing value at a changed width; 2.45), ECC-2195 (a descriptor after a
    delayed replication in one sequence; 2.47) and ECC-2300 (a delayed
    factor of 0 followed by more descriptors; 2.48). What 2.34.1 makes of
    each is recorded beside it.

Where eccodes can't encode a case, the message is written here bit by bit
and the values the builder wrote are the expected ones. Where eccodes
decodes a case against the WMO Manual on Codes, the oracle holds the
specification's values and records what eccodes 2.48.0 reads, with the
clause, as a divergence:

  * Table C note 10: operators aren't applied to class 31, so a delayed
    replication factor read while 2 01 is in force keeps its Table B width.
    eccodes 2.34.1 widens it; 2.48.0 no longer does.
  * Table B note 127: under 0 31 011 and 0 31 012, a delayed descriptor and
    data repetition, the value of a single element is read once and
    repeated. Several descriptors are read once and repeated as well, which
    generalizes the note. eccodes reads them once per repetition, as for a
    replication.
  * Table C, 2 06: "YYY bits of data are described by the immediately
    following descriptor", one descriptor. eccodes reads the element after
    a described code table element at the 2 06 width as well.

Compressed messages (#1996) are flattened the same way, one list of
`[code, value]` per subset. `bufr_dump -jf` prints an element that varies
across subsets as one list of values and one that doesn't as one value,
which `dump` spreads back over the subsets. Their fixtures:

  * `ecmwf_tc_ensemble.bufr`, which #1994 committed: one compressed message,
    a subset per ensemble member.
  * `synop_compressed.bufr`: one compressed SYNOP of 13 stations (3 07 080),
    cut from a bulletin file on DWD's open data server, which the builder
    downloads and pins (`--from DIR` reads a copy kept under the URL's file
    name instead).
  * `compressed.bufr`: messages eccodes 2.48.0 encodes compressed, and
    messages written here bit by bit for what it can't encode or reads
    against the specification and BUFRLIB (see `compressed_cases`).
  * `flags.bufr` (#2754): flag table values with flags both set and clear
    (see `flag_cases`).

Run from the repository root:

    python3 tools/build_bufr_decode_fixtures.py [--from DIR] [--only NAME]

`--only flags.bufr` rebuilds one hand-built file and skips the download and
the real fixtures.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import subprocess
import tempfile
import urllib.request
from pathlib import Path

import eccodes as ec

ROOT = Path(__file__).resolve().parent.parent
FIXTURES = ROOT / "crates" / "fieldglass-bufr" / "tests" / "fixtures"
PINNED = "2.34.1"
NEWER = "2.48.0"
PINNED_DUMP = "bufr_dump"

# A GTS bulletin file of SYNOPs from many WMO members, as DWD's open data
# server relays them. The server keeps a file for a few days only.
SYNOP_URL = (
    "https://opendata.dwd.de/weather/weather_reports/synoptic/international/"
    "Z__C_EDZW_20261213124100_bda01%2Csynop_bufr_999999_999999__MW_598.bin"
)
SYNOP_SHA256 = "36cc77b507dbe515054201325ff37f726c63c094879b7cf9f0e76c0d14647fc5"
# The compressed message of 13 subsets from Moscow (center 4) in that file.
SYNOP_OFFSET = 2961


def run(*args: str) -> str:
    out = subprocess.run(args, check=True, capture_output=True, text=True, encoding="utf-8")
    return out.stdout


def newer_bin() -> Path:
    import eccodeslib  # the wheel's binaries live beside it

    return Path(eccodeslib.__file__).resolve().parent / "bin"


def check_versions() -> None:
    pinned = run("codes_info", "-v").strip()
    if pinned != PINNED:
        raise SystemExit(f"eccodes {pinned} on the PATH; the oracle is pinned to {PINNED}")
    newer = run(str(newer_bin() / "codes_info"), "-v").strip()
    if newer != NEWER or ec.codes_get_api_version() != NEWER:
        raise SystemExit(f"the eccodes wheel is {newer}; this builder wants {NEWER}")


def dump(tool: str, path: Path, count: int) -> list | str:
    """Message `count` of `path` (from 1) as `bufr_dump -jf` flattens it:
    a list of subsets, each a list of `[code, value]`, the code `"text"` for
    the characters of 2 05, which `-jf` gives no code. The first line of the
    error when eccodes can't decode it.

    `-jf` prints a number with `%g`, six significant digits, so these values
    are compared to the exact ones only that far (see `agrees`)."""
    out = subprocess.run(
        [tool, "-jf", "-w", f"count={count}", str(path)],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    errors = [line for line in out.stderr.splitlines() if "ERROR" in line]
    if out.returncode != 0 or errors:
        return (errors or out.stderr.splitlines() or ["failed"])[0].strip()
    items = json.loads(out.stdout)["messages"]
    subsets_in, compressed = shape(path, count)
    if compressed:
        # One item per element; a list when it varies across subsets.
        spread: list = [[] for _ in range(subsets_in)]
        for item in items:
            code = int(item["code"]) if "code" in item else item["key"]
            value = item["value"]
            values = value if isinstance(value, list) else [value] * subsets_in
            if len(values) != subsets_in:
                return f"{item['key']} has {len(values)} values for {subsets_in} subsets"
            for subset, v in zip(spread, values):
                subset.append([code, v])
        return spread
    subsets: list = []
    for item in items:
        if item["key"] == "subsetNumber":
            subsets.append([])
            continue
        if not subsets:
            subsets.append([])
        code = int(item["code"]) if "code" in item else item["key"]
        subsets[-1].append([code, item["value"]])
    return subsets


def handle(path: Path, count: int):
    """Message `count` of `path` (from 1), as an eccodes 2.48.0 handle."""
    with path.open("rb") as f:
        for _ in range(count - 1):
            ec.codes_release(ec.codes_bufr_new_from_file(f))
        return ec.codes_bufr_new_from_file(f)


def shape(path: Path, count: int) -> tuple[int, bool]:
    """Message `count`'s subset count, and whether it is compressed."""
    h = handle(path, count)
    try:
        return ec.codes_get(h, "numberOfSubsets"), ec.codes_get(h, "compressedData") == 1
    finally:
        ec.codes_release(h)


def exact_compressed(path: Path, count: int) -> list:
    """Compressed message `count` of `path` read with the eccodes 2.48.0
    Python API, at full double precision: a list of `[code, value]` per
    subset, in data order. eccodes gives an element one value when every
    subset has it, and one per subset otherwise."""
    h = handle(path, count)
    try:
        ec.codes_set(h, "unpack", 1)
        n = ec.codes_get(h, "numberOfSubsets")
        out: list = [[] for _ in range(n)]
        it = ec.codes_bufr_keys_iterator_new(h)
        while ec.codes_bufr_keys_iterator_next(it):
            key = ec.codes_bufr_keys_iterator_get_name(it)
            if not key.startswith("#"):
                continue
            name = key.split("#", 2)[2]
            if name == "text":
                code: int | str = "text"
            else:
                try:
                    code = ec.codes_get(h, f"{key}->code", ktype=int)
                except ec.KeyValueNotFoundError:
                    continue
            if ec.codes_get_native_type(h, key) is str:
                values: list = [
                    None if s == "" or set(s) <= {"\xff"} else s
                    for s in ec.codes_get_string_array(h, key)
                ]
            else:
                values = [
                    None if v == ec.CODES_MISSING_DOUBLE else (int(v) if v == int(v) else float(v))
                    for v in ec.codes_get_double_array(h, key)
                ]
            if len(values) == 1:
                values = values * n
            if len(values) != n:
                raise SystemExit(f"{path.name} message {count}: {key} has {len(values)} values")
            for subset, v in zip(out, values):
                subset.append([code, v])
        ec.codes_bufr_keys_iterator_delete(it)
        return out
    finally:
        ec.codes_release(h)


def exact(path: Path, count: int) -> list:
    """Message `count` of `path` read with the eccodes 2.48.0 Python API, in
    data order: `[code, value]` per data key, at full double precision."""
    h = handle(path, count)
    try:
        ec.codes_set(h, "unpack", 1)
        it = ec.codes_bufr_keys_iterator_new(h)
        out = []
        while ec.codes_bufr_keys_iterator_next(it):
            key = ec.codes_bufr_keys_iterator_get_name(it)
            if not key.startswith("#"):
                continue
            name = key.split("#", 2)[2]
            if name == "text":
                code: int | str = "text"
            else:
                try:
                    code = ec.codes_get(h, f"{key}->code", ktype=int)
                except ec.KeyValueNotFoundError:
                    continue
            if ec.codes_is_missing(h, key):
                value = None
            elif ec.codes_get_native_type(h, key) is str:
                value = ec.codes_get_string(h, key)
            else:
                value = ec.codes_get_double(h, key)
                if value == int(value):
                    value = int(value)
            out.append([code, value])
        ec.codes_bufr_keys_iterator_delete(it)
        return out
    finally:
        ec.codes_release(h)


def split_like(flat: list, subsets: list) -> list:
    """`flat`, cut into the subsets `bufr_dump -jf` printed, whose codes it
    must match one for one."""
    out, at = [], 0
    for subset in subsets:
        part = flat[at : at + len(subset)]
        if [c for c, _ in part] != [c for c, _ in subset]:
            raise SystemExit("the Python API and bufr_dump -jf list different elements")
        out.append(part)
        at += len(subset)
    if at != len(flat):
        raise SystemExit("the Python API lists more elements than bufr_dump -jf")
    return out


def agrees(printed: list | str, values: list) -> bool:
    """Whether `-jf` output says what `values` say, to the six significant
    digits it prints a number with. Text is compared without trailing
    spaces, which eccodes drops."""
    if isinstance(printed, str) or len(printed) != len(values):
        return False
    for a, b in zip(printed, values):
        if len(a) != len(b):
            return False
        for (ca, va), (cb, vb) in zip(a, b):
            if ca != cb and not (ca == "text" and isinstance(cb, int) and cb // 1000 == 205):
                return False
            if isinstance(vb, str):
                if not isinstance(va, str) or va.rstrip(" ") != vb.rstrip(" "):
                    return False
            elif isinstance(vb, dict):
                return False
            elif vb is None or va is None:
                if va is not vb:
                    return False
            elif float(f"{vb:g}") != va:
                return False
    return True


# ---- hand-built messages ---------------------------------------------------


class Bits:
    """Section 4's data, written most significant bit first."""

    def __init__(self) -> None:
        self.bits: list[int] = []

    def put(self, value: int, width: int) -> "Bits":
        if value < 0 or value >= 1 << width:
            raise SystemExit(f"{value} doesn't fit {width} bits")
        self.bits.extend((value >> (width - 1 - i)) & 1 for i in range(width))
        return self

    def ones(self, width: int) -> "Bits":
        return self.put((1 << width) - 1, width)

    def text(self, text: str, chars: int) -> "Bits":
        data = text.encode("ascii").ljust(chars, b" ")
        for b in data[:chars]:
            self.put(b, 8)
        return self

    def octets(self) -> bytes:
        bits = self.bits + [0] * (-len(self.bits) % 8)
        return bytes(int("".join(map(str, bits[i : i + 8])), 2) for i in range(0, len(bits), 8))

    # Compressed data (Regulation 94.6.3 note 2): per element, the local
    # reference value R0 at the element's width, a 6-bit NBINC, then one
    # increment of NBINC bits per subset.

    def numbers(self, values: list, width: int) -> "Bits":
        """One element over every subset, as stored values (the Table B
        reference taken off), `None` for missing. R0 is the least, and the
        increments get one bit more than the largest needs when it would
        otherwise be all ones, which is missing."""
        present = [v for v in values if v is not None]
        if not present:
            return self.ones(width).put(0, 6)
        low = min(present)
        if all(v == low for v in values):
            return self.put(low, width).put(0, 6)
        nbinc = (max(present) - low + 1).bit_length()
        self.put(low, width).put(nbinc, 6)
        for v in values:
            if v is None:
                self.ones(nbinc)
            else:
                self.put(v - low, nbinc)
        return self

    def texts(self, values: list, chars: int) -> "Bits":
        """One character element over every subset, `None` for missing: the
        common value in R0 with NBINC 0 when every subset has it, or R0 all
        zeros and NBINC the width in octets, each subset's characters as its
        increment."""
        if all(v == values[0] for v in values):
            if values[0] is None:
                return self.ones(chars * 8).put(0, 6)
            return self.text(values[0], chars).put(0, 6)
        self.put(0, chars * 8).put(chars, 6)
        for v in values:
            if v is None:
                self.ones(chars * 8)
            else:
                self.text(v, chars)
        return self


def section(body: bytes) -> bytes:
    return (3 + len(body)).to_bytes(3, "big") + body


def descriptor(number: int) -> bytes:
    f, x, y = number // 100000, number // 1000 % 100, number % 1000
    return ((f << 14) | (x << 8) | y).to_bytes(2, "big")


def message(descriptors: list[int], data: Bits, subsets: int = 1, compressed: bool = False) -> bytes:
    """An edition 4 message of master table version 38, of observed data,
    compressed or not."""
    section_1 = section(
        bytes([0])  # master table
        + (98).to_bytes(2, "big")  # center
        + (0).to_bytes(2, "big")  # sub-center
        + bytes([0, 0, 0, 0, 255, 38, 0])  # update, flags, category, subcategories, versions
        + (2026).to_bytes(2, "big")
        + bytes([12, 13, 6, 0, 0])
    )
    section_3 = section(
        b"\0"
        + subsets.to_bytes(2, "big")
        + bytes([0xC0 if compressed else 0x80])
        + b"".join(map(descriptor, descriptors))
    )
    section_4 = section(b"\0" + data.octets())
    body = section_1 + section_3 + section_4 + b"7777"
    return b"BUFR" + (8 + len(body)).to_bytes(3, "big") + bytes([4]) + body


# ---- messages eccodes encodes ----------------------------------------------


def encoded(
    descriptors: list[int],
    values: dict[str, list],
    subsets: int = 1,
    factors: dict[str, list[int]] | None = None,
    references: list[int] | None = None,
    compressed: bool = False,
) -> bytes:
    """A message eccodes 2.48.0 encodes: edition 4, master table version 38,
    `values` set by key over every occurrence in order. Compressed, a value
    is a list of one per subset, or one value for them all."""
    h = ec.codes_bufr_new_from_samples("BUFR4")
    try:
        ec.codes_set(h, "masterTablesVersionNumber", 38)
        ec.codes_set(h, "localTablesVersionNumber", 0)
        ec.codes_set(h, "numberOfSubsets", subsets)
        ec.codes_set(h, "compressedData", 1 if compressed else 0)
        for key, counts in (factors or {}).items():
            ec.codes_set_array(h, key, counts)
        if references is not None:
            ec.codes_set_array(h, "inputOverriddenReferenceValues", references)
        ec.codes_set_array(h, "unexpandedDescriptors", descriptors)
        for key, value in values.items():
            for rank, v in enumerate(value, start=1):
                name = f"#{rank}#{key}"
                if isinstance(v, list) and any(isinstance(x, str) for x in v):
                    # eccodes writes a missing text as zero octets, which
                    # reads back as missing (see NOTICE.md).
                    ec.codes_set_string_array(h, name, ["" if x is None else x for x in v])
                elif isinstance(v, list):
                    ec.codes_set_double_array(
                        h, name, [ec.CODES_MISSING_DOUBLE if x is None else float(x) for x in v]
                    )
                elif v is None:
                    ec.codes_set_missing(h, name)
                else:
                    ec.codes_set(h, name, v)
        ec.codes_set(h, "pack", 1)
        return ec.codes_get_message(h)
    finally:
        ec.codes_release(h)


MISSING = None


def cases() -> dict[str, list[dict]]:
    """Each file's messages: how it was built, and, for one written by hand,
    the values expected per the specification."""
    operators = [
        {
            "name": "2 01 and 2 02, cancelled, with a missing value at the changed width (ECC-2189)",
            "bytes": encoded(
                [201134, 202130, 12101, 12101, 201000, 12101, 202000, 12101, 7004],
                {"airTemperature": [287.125, MISSING, 6.25, 287.12], "pressure": [101320]},
            ),
        },
        {
            "name": "2 03: new reference values, applied, then cancelled",
            "bytes": encoded(
                [203012, 12101, 7004, 203255, 12101, 7004, 12101, 203000, 12101],
                {
                    "airTemperature": [-10.5, 0.25, 250.0],
                    "pressure": [-5000],
                },
                references=[-2000, -1000],
            ),
        },
        {
            "name": "2 07: scale, reference and width together, then cancelled",
            "bytes": encoded(
                [207002, 12101, 12101, 207000, 12101, 7004],
                {"airTemperature": [287.1234, MISSING, 287.12], "pressure": [101320]},
            ),
        },
        {
            "name": "2 08: a character field widened, then cancelled",
            "bytes": encoded(
                [208030, 1015, 208000, 1015, 1015],
                {"stationOrSiteName": ["A NAME OF THIRTY CHARACTERS 30", "TWENTY CHARACTERS 20", MISSING]},
            ),
        },
        hand(
            "2 05: characters with no descriptor of their own",
            [12101, 205004, 12101, 205002, 12101],
            Bits().put(28712, 16).text("WMO ", 4).put(28713, 16).text("ab", 2).put(28714, 16),
            [[[12101, 287.12], [205004, "WMO "], [12101, 287.13], [205002, "ab"], [12101, 287.14]]],
        ),
        hand(
            "2 06: a local element skipped, and a numeric element it describes",
            [206020, 63255, 12101, 206012, 12101, 12101],
            Bits().put(0xABCDE, 20).put(28712, 16).put(4000, 12).put(28714, 16),
            # eccodes can't decode 0 63 255, which it has no table for: the
            # values are the specification's, and eccodes' reading of a
            # known numeric element under 2 06 (width YYY, reference 0, scale
            # 0, ADR-0020 decision 6).
            [[[63255, {"skipped": 20}], [12101, 287.12], [12101, 4000], [12101, 287.14]]],
        ),
        {
            "name": "missing values: all ones, except at a width of 1 bit",
            "bytes": encoded(
                [12101, 2001, 2002, 1015, 201113, 12101, 201000],
                {
                    # 0 12 101 is 1 bit under 2 01 113, and 1 is its value.
                    "airTemperature": [MISSING, 0.01],
                    "stationType": [MISSING],
                    "instrumentationForWindMeasurement": [MISSING],
                    "stationOrSiteName": [MISSING],
                },
            ),
        },
    ]
    replications = [
        {
            "name": "fixed replication, nested (ECC-971)",
            "bytes": encoded(
                [103002, 7004, 101002, 12101, 12103],
                {
                    "pressure": [85000, 70000],
                    "airTemperature": [280.1, 279.1, 270.1, 269.1],
                    "dewpointTemperature": [260.5],
                },
            ),
        },
        {
            "name": "delayed replication: 0 31 000, 0 31 001 and 0 31 002",
            "bytes": encoded(
                [101000, 31000, 12101, 101000, 31001, 7004, 101000, 31002, 11001],
                {
                    "airTemperature": [280.5],
                    "pressure": [100000, 85000, 70000],
                    "windDirection": [10, 20, 30, 40, 50],
                },
                factors={
                    "inputShortDelayedDescriptorReplicationFactor": [1],
                    "inputDelayedDescriptorReplicationFactor": [3],
                    "inputExtendedDelayedDescriptorReplicationFactor": [5],
                },
            ),
        },
        {
            "name": "a descriptor after a delayed replication in one sequence (ECC-2195)",
            "bytes": encoded(
                [306017],
                {
                    "indicatorForDigitization": [1],
                    "temperatureOrSalinityMeasurementQualifier": [2, 3],
                    "waterPressure": [100000, 200000],
                    "qualifierForGtsppQualityFlag": [1, 2, 3, 4],
                    "globalGtsppQualityFlag": [1, 1, 2, 2],
                    "oceanographicWaterTemperature": [290.125, 289.5],
                },
                factors={"inputExtendedDelayedDescriptorReplicationFactor": [2]},
            ),
        },
        {
            "name": "a delayed factor of 0, then more descriptors (ECC-2300)",
            "bytes": encoded(
                [101000, 31001, 12101, 7004, 12103],
                {"pressure": [85000], "dewpointTemperature": [270.5]},
                factors={"inputDelayedDescriptorReplicationFactor": [0]},
            ),
        },
        {
            "name": "nested delayed replications, an inner factor 0 (ECC-2153)",
            "bytes": encoded(
                [104000, 31001, 7004, 101000, 31001, 12101, 12103],
                {
                    "pressure": [100000, 85000, 70000],
                    "airTemperature": [280.1, 280.2, 270.1],
                    "dewpointTemperature": [250.5],
                },
                factors={"inputDelayedDescriptorReplicationFactor": [3, 2, 0, 1]},
            ),
        },
        {
            "name": "three levels of delayed replication, the innermost 0 under a middle 1 (ECC-2153)",
            "bytes": encoded(
                [107000, 31001, 7004, 104000, 31001, 12101, 101000, 31001, 12103, 11001],
                {
                    "pressure": [100000, 85000],
                    "airTemperature": [280.1, 270.1],
                    "dewpointTemperature": [260.5],
                    "windDirection": [90],
                },
                factors={"inputDelayedDescriptorReplicationFactor": [2, 1, 0, 1, 1]},
            ),
        },
        {
            "name": "three subsets, with their own delayed factors, and 2 01 left in force at the end",
            "bytes": encoded(
                [101000, 31001, 12101, 7004, 201129, 12103],
                {
                    "airTemperature": [280.1, 280.2, 270.1],
                    "pressure": [100000, 85000, 70000],
                    "dewpointTemperature": [250.5, 251.5, 252.5],
                },
                subsets=3,
                factors={"inputDelayedDescriptorReplicationFactor": [2, 0, 1]},
            ),
        },
    ]
    divergences = [
        hand(
            "Table C note 10: a delayed factor read under 2 01 keeps its Table B width",
            [201130, 101000, 31001, 12101, 201000, 7004],
            # The factor 0 31 001 is 8 bits; 0 12 101 is 16 + 2.
            Bits().put(2, 8).put(28712, 18).put(28713, 18).put(8500, 14),
            [[[31001, 2], [12101, 287.12], [12101, 287.13], [7004, 85000]]],
        ),
        hand(
            "Table B note 127: one element read once and repeated; two, generalizing the note",
            [101000, 31011, 12101, 102000, 31012, 7004, 12103, 11001],
            Bits().put(3, 8).put(28712, 16).put(2, 16).put(8500, 14).put(27050, 16).put(90, 9),
            [
                [
                    [31011, 3],
                    [12101, 287.12],
                    [12101, 287.12],
                    [12101, 287.12],
                    [31012, 2],
                    [7004, 85000],
                    [12103, 270.5],
                    [7004, 85000],
                    [12103, 270.5],
                    [11001, 90],
                ]
            ],
        ),
        hand(
            "Table C, 2 06: it describes one descriptor, a code table element here",
            [206006, 2001, 12101],
            # 0 02 001 is 2 bits in Table B; 2 06 006 says 6.
            Bits().put(3, 6).put(28712, 16),
            [[[2001, 3], [12101, 287.12]]],
        ),
    ]
    return {
        "operators.bufr": operators,
        "replications.bufr": replications,
        "divergences.bufr": divergences,
        "compressed.bufr": compressed_cases(),
        "flags.bufr": flag_cases(),
    }


def flag_cases() -> list[dict]:
    """`flags.bufr` (#2754): flag table values with some flags set and some
    clear, of tables whose entries say what a clear flag means: 0 40 023,
    0 40 011 and 0 25 096 one flag per entry, and 0 33 052 one entry for
    twenty bits; and set bits no entry names. eccodes 2.48.0 encodes it.
    (0 31 031, one bit wide, is in `compressed.bufr`; eccodes won't set a
    class 31 element by key.)"""
    return [
        {
            "name": "flag tables with flags both set and clear",
            "bytes": encoded(
                [40023] * 8 + [40011] * 4 + [33052] * 2 + [25096] * 2,
                {
                    # 5 bits: bit 1 alone, bits 2 and 4, none, bits 1 to 4,
                    # bits 2 to 5, bit 2 alone, bit 5 alone (no entry names
                    # it), and all five (missing).
                    "auxiliaryAltimeterStateFlags": [
                        0b10000, 0b01010, 0, 0b11110, 0b01111, 0b01000, 0b00001, MISSING,
                    ],
                    # 8 bits: bit 1 alone, bit 2 alone, none, and bit 8
                    # alone (no entry names it).
                    "interpolationFlag": [0b10000000, 0b01000000, 0, 0b00000001],
                    # 21 bits: bit 21 alone, which no entry names, and none.
                    "sBandOceanRetrackingQuality": [1, 0],
                    # 5 bits: bits 1 and 3, and none.
                    "radiometerStateFlag": [0b10100, 0],
                },
            ),
        },
    ]


def compressed_cases() -> list[dict]:
    """`compressed.bufr`: what eccodes encodes compressed, then what it can't
    encode, or reads against the specification and BUFRLIB, written by hand.

    A hand-built message's increments are written by `Bits.numbers` and
    `Bits.texts` as Regulation 94.6.3 note 2 lays them out, from stored
    values: the value times ten to the scale, less the reference."""
    return [
        {
            "name": "numbers, codes and text varying, a missing value in one subset, an element missing in all, one the same in all",
            "bytes": encoded(
                [1015, 2001, 12101, 12103, 7004, 11001],
                {
                    "stationOrSiteName": [["ALPHA", "BRAVO", MISSING]],
                    "stationType": [[0, 1, MISSING]],
                    "airTemperature": [[280.1, MISSING, 270.25]],
                    "dewpointTemperature": [MISSING],
                    "pressure": [85000],
                    "windDirection": [[10, 20, 30]],
                },
                subsets=3,
                compressed=True,
            ),
        },
        {
            "name": "2 01, 2 02, 2 07 and 2 08 in force over every subset",
            "bytes": encoded(
                [201134, 202130, 12101, 201000, 202000, 12101, 207002, 12101, 207000, 208030, 1015, 208000],
                {
                    "airTemperature": [[287.125, MISSING], [6.25, 6.5], [287.1234, 288.0]],
                    "stationOrSiteName": [["A NAME OF THIRTY CHARACTERS 30", "SHORT"]],
                },
                subsets=2,
                compressed=True,
            ),
        },
        {
            "name": "delayed replications whose counts every subset shares",
            "bytes": encoded(
                [101000, 31001, 12101, 102000, 31002, 7004, 11001],
                {
                    "airTemperature": [[280.1, 280.2, 280.3], [270.1, 270.2, 270.3]],
                    "pressure": [85000],
                    "windDirection": [[10, 20, 30]],
                },
                subsets=3,
                factors={
                    "inputDelayedDescriptorReplicationFactor": [2],
                    "inputExtendedDelayedDescriptorReplicationFactor": [1],
                },
                compressed=True,
            ),
        },
        hand(
            "2 05 and a 1-bit element: 2 05's characters by octets, and a 1-bit increment of 1 that is a value",
            [205003, 2002, 31031, 12101],
            Bits()
            .texts(["ABC", "ABD", "ABC"], 3)
            # 0 02 002 is a 4-bit flag table: missing, 3, 3.
            .numbers([None, 3, 3], 4)
            # 0 31 031 is 1 bit, so all ones in a 1-bit increment is 1.
            .put(0, 1)
            .put(1, 6)
            .put(0, 1)
            .put(1, 1)
            .put(1, 1)
            .numbers([28712, 28713, 28712], 16),
            [
                [[205003, "ABC"], [2002, None], [31031, 0], [12101, 287.12]],
                [[205003, "ABD"], [2002, 3], [31031, 1], [12101, 287.13]],
                [[205003, "ABC"], [2002, 3], [31031, 1], [12101, 287.12]],
            ],
            subsets=3,
        ),
        hand(
            "2 06: a local element skipped over every subset, R0, NBINC and increments",
            [206012, 63255, 12101],
            Bits().numbers([100, 4000], 12).numbers([28712, 28714], 16),
            [
                [[63255, {"skipped": 12}], [12101, 287.12]],
                [[63255, {"skipped": 12}], [12101, 287.14]],
            ],
            subsets=2,
        ),
        hand(
            "2 03 (ECC-2136): new reference values, each R0 and NBINC as BUFRLIB reads them",
            [203012, 12101, 7004, 203255, 12101, 7004, 203000, 12101],
            Bits()
            # -2000 and -1000, sign and magnitude in 12 bits, every subset
            # the same.
            .numbers([0x800 | 2000] * 3, 12)
            .numbers([0x800 | 1000] * 3, 12)
            # 0 12 101 under -2000: -10.5, 0.25, missing.
            .numbers([950, 2025, None], 16)
            # 0 07 004 under -1000, scale -1: -5000, 0, 1000 Pa.
            .numbers([500, 1000, 1100], 14)
            # 0 12 101 under Table B's 0 after 2 03 000.
            .numbers([28712, 28713, 28714], 16),
            [
                [[12101, -10.5], [7004, -5000], [12101, 287.12]],
                [[12101, 0.25], [7004, 0], [12101, 287.13]],
                [[12101, None], [7004, 1000], [12101, 287.14]],
            ],
            subsets=3,
            values_from="BUFRLIB (NCEPLIBS-bufr rdcmps) and pybufrkit, which read R0 and NBINC for each",
        ),
        hand(
            "a delayed factor with increments that are all the same: every subset's count is 2",
            [101000, 31001, 12101],
            Bits().put(1, 8).put(2, 6).put(1, 2).put(1, 2).numbers([28712, 28713], 16).numbers([28714, 28715], 16),
            [
                [[31001, 2], [12101, 287.12], [12101, 287.14]],
                [[31001, 2], [12101, 287.13], [12101, 287.15]],
            ],
            subsets=2,
        ),
        {
            "name": "subsets whose delayed replication counts disagree: refused",
            "bytes": message(
                [101000, 31001, 12101],
                # The factor: R0 1, NBINC 1, increments 0 and 1, so subset 0
                # repeats once and subset 1 twice.
                Bits().put(1, 8).put(1, 6).put(0, 1).put(1, 1).numbers([28712, 28713], 16),
                subsets=2,
                compressed=True,
            ),
            "refused": "delayed replication factor 0 31 001",
        },
        hand(
            "R0 all ones with increments after it: missing in every subset (Regulation 94.1.7)",
            [12101, 1015, 7004],
            Bits()
            # 0 12 101: R0 all ones, NBINC 2, increments 0 and 1.
            .ones(16)
            .put(2, 6)
            .put(0, 2)
            .put(1, 2)
            # 0 01 015: R0 all ones, NBINC 3 octets, "ABC" and "ABD".
            .ones(160)
            .put(3, 6)
            .text("ABC", 3)
            .text("ABD", 3)
            # 0 07 004, scale -1: 5000 and 10000 Pa, read after the two.
            .numbers([500, 1000], 14),
            [
                [[12101, None], [1015, None], [7004, 5000]],
                [[12101, None], [1015, None], [7004, 10000]],
            ],
            subsets=2,
        ),
    ]


def hand(
    name: str,
    descriptors: list[int],
    data: Bits,
    expected: list,
    subsets: int = 1,
    values_from: str = "specification",
) -> dict:
    return {
        "name": name,
        "bytes": message(descriptors, data, subsets=subsets, compressed=subsets > 1),
        "expected": expected,
        "values_from": values_from,
    }


def oracle_for(path: Path, built: list[dict]) -> list[dict]:
    newer_tool = str(newer_bin() / "bufr_dump")
    out = []
    for count, case in enumerate(built, start=1):
        newer = dump(newer_tool, path, count)
        pinned = dump(PINNED_DUMP, path, count)
        entry: dict = {"name": case["name"]}
        if "refused" in case:
            # No values: the reader refuses it, naming this.
            entry["built_by"] = "hand"
            entry["refused"] = case["refused"]
            for version, printed in [(NEWER, newer), (PINNED, pinned)]:
                entry["eccodes_" + version.replace(".", "_") + "_jf"] = printed
            out.append(entry)
            continue
        if "expected" in case:
            entry["built_by"] = "hand"
            entry["values_from"] = case["values_from"]
            entry["subsets"] = case["expected"]
        else:
            if isinstance(newer, str):
                raise SystemExit(f"{path.name} message {count}: eccodes {NEWER} can't decode its own: {newer}")
            entry["built_by"] = f"eccodes {NEWER}"
            entry["values_from"] = f"eccodes {NEWER}"
            entry["subsets"] = values_of(path, count, newer)
        for version, printed in [(NEWER, newer), (PINNED, pinned)]:
            if not agrees(printed, entry["subsets"]):
                entry["eccodes_" + version.replace(".", "_") + "_jf"] = printed
        out.append(entry)
    return out


def write_values(path: Path, messages: list[dict]) -> None:
    lines = ["{", f' "messages": [']
    for i, m in enumerate(messages):
        sep = "," if i + 1 < len(messages) else ""
        lines.append("  " + json.dumps(m, ensure_ascii=True, separators=(",", ":")) + sep)
    lines += [" ]", "}"]
    (path.parent / f"{path.name}.values.json").write_text("\n".join(lines) + "\n", encoding="utf-8")


def values_of(path: Path, count: int, printed: list) -> list:
    """Message `count`'s subsets at full precision, cut as `printed`, the
    `bufr_dump -jf` of it, lists them."""
    if shape(path, count)[1]:
        values = exact_compressed(path, count)
        if [[c for c, _ in s] for s in values] != [[c for c, _ in s] for s in printed]:
            raise SystemExit("the Python API and bufr_dump -jf list different elements")
        return values
    return split_like(exact(path, count), printed)


def real(name: str) -> None:
    """A real fixture's values from the eccodes 2.48.0 Python API, at full
    precision, which the pinned 2.34.1 `bufr_dump -jf` must agree with as
    far as it prints."""
    path = FIXTURES / name
    count = int(run("bufr_count", str(path)).strip())
    messages = []
    for n in range(1, count + 1):
        pinned = dump(PINNED_DUMP, path, n)
        if isinstance(pinned, str):
            raise SystemExit(f"{name} message {n}: {pinned}")
        values = values_of(path, n, pinned)
        if not agrees(pinned, values):
            raise SystemExit(f"{name} message {n}: eccodes {PINNED} and {NEWER} disagree")
        messages.append({"values_from": f"eccodes {NEWER}, agreeing with {PINNED}", "subsets": values})
    write_values(path, messages)
    print(f"{name}: {count} messages")


def synop(from_dir: Path | None) -> None:
    """`synop_compressed.bufr`: the compressed message at `SYNOP_OFFSET` of
    the pinned bulletin file."""
    if from_dir is not None:
        data = (from_dir / SYNOP_URL.rsplit("/", 1)[1].replace("%2C", ",")).read_bytes()
    else:
        with urllib.request.urlopen(SYNOP_URL) as response:
            data = response.read()
    found = hashlib.sha256(data).hexdigest()
    if found != SYNOP_SHA256:
        raise SystemExit(f"{SYNOP_URL}: SHA-256 {found}, pinned {SYNOP_SHA256}")
    if data[SYNOP_OFFSET : SYNOP_OFFSET + 4] != b"BUFR":
        raise SystemExit(f"no BUFR at {SYNOP_OFFSET}")
    length = int.from_bytes(data[SYNOP_OFFSET + 4 : SYNOP_OFFSET + 7], "big")
    message = data[SYNOP_OFFSET : SYNOP_OFFSET + length]
    if message[-4:] != b"7777":
        raise SystemExit(f"the message at {SYNOP_OFFSET} doesn't end in 7777")
    (FIXTURES / "synop_compressed.bufr").write_bytes(message)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--from", dest="from_dir", type=Path, help="read the download from here")
    parser.add_argument(
        "--only", action="append", metavar="NAME", help="build only this hand-built file, as flags.bufr; repeatable"
    )
    args = parser.parse_args()
    check_versions()
    built_cases = cases()
    if args.only:
        unknown = sorted(set(args.only) - set(built_cases))
        if unknown:
            raise SystemExit(f"no hand-built file {', '.join(unknown)}")
        built_cases = {name: built for name, built in built_cases.items() if name in args.only}
    else:
        synop(args.from_dir)
        for name in ["dwd_temp.bufr", "ecmwf_tc_tracks.bufr", "ecmwf_tc_ensemble.bufr", "synop_compressed.bufr"]:
            real(name)
    for name, built in built_cases.items():
        path = FIXTURES / name
        path.write_bytes(b"".join(case["bytes"] for case in built))
        write_values(path, oracle_for(path, built))
        print(f"{name}: {len(built)} messages, {path.stat().st_size} bytes")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
