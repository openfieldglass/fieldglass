//! How a decoder refuses a WMO code-table value it does not decode.
//!
//! A one-octet GRIB2 code table splits its 256 values into the entries it
//! defines, reserved ranges, often a range reserved for local use (192 to
//! 254), and 255 for missing. A decoder that meets a value outside the
//! entries it reads says which of those it is, because the two error kinds
//! mean different things to a caller (#1061):
//!
//! - **Reserved**: the edition of the table this build knows (WMO GRIB2
//!   tables version 37) gives the value no meaning. In a message that follows
//!   that edition or an earlier published one (1 to 37) the section is read
//!   as damaged: [`FieldglassError::Parse`]. A message whose §1 states a
//!   newer master tables version (38 to 254) may use a value that edition
//!   assigned, one that states 0 follows the experimental tables, whose
//!   entries this build does not know, and one that states 255 uses only
//!   local tables, which may use the whole range; so there the same value is
//!   a valid file this build does not read:
//!   [`FieldglassError::UnsupportedSection`]. See [`Tables`].
//! - **Local use**: valid GRIB2 whose meaning a center defines, which this
//!   build does not read. [`FieldglassError::UnsupportedSection`].
//! - **Missing (255)**: the section does not state the value. Every caller
//!   here needs it to decode, so the section cannot be decoded.
//!   [`FieldglassError::Parse`], whatever the tables version.
//!
//! An entry the table defines and the decoder does not read (IEEE 128-bit,
//! say) is the caller's own [`FieldglassError::UnsupportedSection`], worded
//! for what it is.
//!
//! Template numbers (Code Tables 3.1, 4.0 and 5.0) are not refused here. A
//! template this build does not model is
//! [`FieldglassError::UnsupportedSection`] whether the table defines its
//! number or reserves it, since a later edition can define a reserved one.

use fieldglass_core::{FieldglassError, FieldglassErrorLocation};

/// A WMO code table, as a refusal names it.
pub(crate) struct CodeTable {
    /// The table's number, `"5.6"`.
    pub number: &'static str,
    /// The field it codes, as a refusal names it.
    pub field: &'static str,
    /// The entries the table defines, in words.
    pub defines: &'static str,
    /// Whether the table reserves 192 to 254 for local use.
    pub local_use: bool,
}

/// Code Table 5.4, group splitting method.
pub(crate) const GROUP_SPLITTING: CodeTable = CodeTable {
    number: "5.4",
    field: "group splitting method",
    defines: "0, row by row, and 1, general",
    local_use: true,
};

/// Code Table 5.5, missing value management for complex packing.
pub(crate) const MISSING_VALUE_MANAGEMENT: CodeTable = CodeTable {
    number: "5.5",
    field: "missing-value management",
    defines: "0, none; 1, primary; and 2, primary and secondary",
    local_use: true,
};

/// Code Table 5.6, order of spatial differencing.
pub(crate) const SPATIAL_DIFFERENCING_ORDER: CodeTable = CodeTable {
    number: "5.6",
    field: "spatial-differencing order",
    defines: "1, first order, and 2, second order",
    local_use: true,
};

/// Code Table 5.7, precision of floating-point numbers.
pub(crate) const PRECISION: CodeTable = CodeTable {
    number: "5.7",
    field: "precision",
    defines: "1, IEEE 32-bit; 2, IEEE 64-bit; and 3, IEEE 128-bit",
    local_use: false,
};

/// Code Table 3.25, type of bi-Fourier truncation (§3).
pub(crate) const BIFOURIER_TRUNCATION: CodeTable = CodeTable {
    number: "3.25",
    field: "bi-Fourier truncation type",
    defines: "77, rectangular; 88, elliptic; and 99, diamond",
    local_use: true,
};

/// Code Table 5.25, type of bi-Fourier sub-truncation (§5).
pub(crate) const BIFOURIER_SUB_TRUNCATION: CodeTable = CodeTable {
    number: "5.25",
    field: "bi-Fourier sub-truncation type",
    defines: "77, rectangular; 88, elliptic; and 99, diamond",
    local_use: false,
};

/// The edition of the WMO GRIB2 master tables a message follows: §1 octet 10
/// (Code Table 1.0, now Common Code Table C-0), which decides what a reserved
/// value means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tables {
    master_version: u8,
}

impl Tables {
    /// The newest master tables version whose reserved ranges this build
    /// knows: the `wmo-im/GRIB2` release the generated tables and the
    /// code-table snapshot are pinned to (`WMO_TAG` in
    /// `tools/gen_wmo_grib2_tables.py`). The ten tables whose reserved values
    /// are refused here (3.8, 3.11, 3.12, 3.13, 3.25, 5.4, 5.5, 5.6, 5.7 and
    /// 5.25) are the same in versions 35 to 38 (#2156).
    pub(crate) const KNOWN_VERSION: u8 = 37;

    /// A message that follows the edition this build knows.
    pub(crate) const KNOWN: Self = Self {
        master_version: Self::KNOWN_VERSION,
    };

    /// The tables a message whose §1 states `master_version` follows.
    pub(crate) const fn of(master_version: u8) -> Self {
        Self { master_version }
    }

    /// Why a value version 37 reserves may still be a valid one in this
    /// message, as a clause a refusal can show, or `None` when it cannot be
    /// and the reserved value is damage.
    ///
    /// - 38 to 254: the message follows a newer edition, which may define it.
    /// - 255: GRIB2 §1 note 2, only local tables are in use, and they may use
    ///   the whole range of a table, its reserved entries included.
    /// - 0: the experimental tables of Code Table 1.0 (Common Code Table
    ///   C-0). They are no published edition, so this build does not know
    ///   what they define, and treats them as it does local tables (#2156).
    /// - 1 to 37: the known edition or an earlier one. The ten tables above
    ///   only gained entries from one edition to the next (eccodes' copies of
    ///   versions 1 to 35, and WMO's of 35 to 38), so a value the known
    ///   edition reserves was reserved in every earlier one too.
    pub(crate) fn reserved_may_be_defined(self) -> Option<String> {
        match self.master_version {
            0 => Some(
                "this message uses the experimental tables (master tables version 0), \
                 which may define it"
                    .to_string(),
            ),
            1..=Self::KNOWN_VERSION => None,
            255 => Some(
                "this message uses only local tables (master tables version 255), \
                 which may define it"
                    .to_string(),
            ),
            v => Some(format!(
                "this message follows version {v} of the GRIB2 tables, which may define it"
            )),
        }
    }

    /// The refusal of a value the known edition reserves. `statement` names
    /// the value and ends at the table that reserves it ("ordering 7 is
    /// reserved in Code Table 3.12"); `defines` is what the table does define.
    /// Where [`Self::reserved_may_be_defined`] is `None` the section is
    /// damaged ([`FieldglassError::Parse`]); otherwise the value may be valid,
    /// and it is not read here ([`FieldglassError::UnsupportedSection`]).
    pub(crate) fn reserved(self, statement: &str, defines: &str) -> FieldglassError {
        match self.reserved_may_be_defined() {
            None => FieldglassError::Parse(format!(
                "{statement}, which defines {defines}, so the section is damaged"
            ))
            .citing(&crate::rules::CODE_TABLE),
            Some(why) => FieldglassError::UnsupportedSection(format!(
                "{statement} as of version {} of the GRIB2 tables, which defines \
                 {defines}; {why}, and Fieldglass does not read it",
                Self::KNOWN_VERSION
            )),
        }
    }
}

impl CodeTable {
    /// The refusal of `value`, which `context` (the template or packing
    /// reading it) met and the table does not define: damage when it is
    /// missing, or reserved in `tables` (see [`Tables::reserved`]), and not
    /// read here when it is for local use.
    ///
    /// `field` overrides the table's own name for the field, for a template
    /// whose key is spelled differently (`unpackedSubsetPrecision`).
    pub(crate) fn refuse(
        &self,
        context: &str,
        field: Option<&str>,
        value: u8,
        tables: Tables,
    ) -> FieldglassError {
        let field = field.unwrap_or(self.field);
        let number = self.number;
        // The section whose template holds the value, which a table's number
        // starts with, so a refusal met while decoding §7 is placed where
        // the value is (ADR-0022): Code Table 3.25 is §3's, 5.4 is §5's.
        let mut place = FieldglassErrorLocation::default();
        place.section = number.split('.').next().and_then(|s| s.parse::<u8>().ok());
        let refusal = match value {
            255 => FieldglassError::Parse(format!(
                "{context}: {field} is coded missing (255 in Code Table {number}), and \
                 the section cannot be decoded without it"
            ))
            .citing(&crate::rules::CODE_TABLE),
            192..=254 if self.local_use => FieldglassError::UnsupportedSection(format!(
                "{context}: {field} {value} is in the range Code Table {number} reserves \
                 for local use, whose meaning a center defines and Fieldglass does not read"
            )),
            _ => tables.reserved(
                &format!("{context}: {field} {value} is reserved in Code Table {number}"),
                self.defines,
            ),
        };
        // Only damage is placed: it is the finding a validating read records
        // there. A value this build does not read stays as it was.
        if refusal.rule().is_some() {
            refusal.at(place)
        } else {
            refusal
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The known edition is the one the code-table snapshot, and so the
    /// generated tables, are pinned to: bumping `WMO_TAG` without moving
    /// [`Tables::KNOWN_VERSION`] fails here (#2156).
    #[test]
    fn the_known_edition_is_the_pinned_wmo_release() {
        let snapshot = include_str!("../tests/fixtures/wmo_code_tables.ref.json");
        let source = format!(
            "\"source\": \"wmo-im/GRIB2 release v{}\"",
            Tables::KNOWN_VERSION
        );
        assert!(snapshot.contains(&source), "the snapshot is not {source}");
    }

    #[test]
    fn each_range_gets_its_kind() {
        let parse = |e: FieldglassError| matches!(e.kind(), FieldglassError::Parse(_));
        let unread =
            |e: FieldglassError| matches!(e.kind(), FieldglassError::UnsupportedSection(_));
        let t = &SPATIAL_DIFFERENCING_ORDER;
        let known = Tables::KNOWN;
        assert!(parse(t.refuse("x", None, 0, known)));
        assert!(parse(t.refuse("x", None, 191, known)));
        assert!(unread(t.refuse("x", None, 192, known)));
        assert!(unread(t.refuse("x", None, 254, known)));
        assert!(parse(t.refuse("x", None, 255, known)));
        // A table with no local-use range reserves 192 to 254 too.
        assert!(parse(PRECISION.refuse("x", None, 192, known)));
        assert!(parse(PRECISION.refuse("x", None, 254, known)));
    }

    /// A reserved value is damage in the known edition and the published
    /// ones before it, and not read here after it, under the experimental
    /// tables (0), or when only local tables are in use (255); local use and
    /// missing do not depend on the edition.
    #[test]
    fn a_newer_edition_makes_a_reserved_value_unread() {
        let parse = |e: FieldglassError| matches!(e.kind(), FieldglassError::Parse(_));
        let unread =
            |e: FieldglassError| matches!(e.kind(), FieldglassError::UnsupportedSection(_));
        let t = &SPATIAL_DIFFERENCING_ORDER;
        for (version, may) in [
            (0, true),
            (1, false),
            (5, false),
            (36, false),
            (37, false),
            (255, true),
            (38, true),
            (254, true),
        ] {
            let tables = Tables::of(version);
            assert_eq!(
                tables.reserved_may_be_defined().is_some(),
                may,
                "version {version}"
            );
            assert_eq!(
                unread(t.refuse("x", None, 3, tables)),
                may,
                "version {version}"
            );
            assert!(
                unread(t.refuse("x", None, 200, tables)),
                "version {version}"
            );
            assert!(parse(t.refuse("x", None, 255, tables)), "version {version}");
        }
        let FieldglassError::UnsupportedSection(text) = t.refuse("x", None, 3, Tables::of(38))
        else {
            panic!("a newer edition's reserved value is not read here");
        };
        assert!(
            text.contains("reserved in Code Table 5.6 as of version 37")
                && text.contains("version 38"),
            "{text}"
        );
        let FieldglassError::UnsupportedSection(text) = t.refuse("x", None, 3, Tables::of(0))
        else {
            panic!("a reserved value under the experimental tables is not read here");
        };
        assert!(text.contains("experimental tables"), "{text}");
        let FieldglassError::UnsupportedSection(text) = t.refuse("x", None, 3, Tables::of(255))
        else {
            panic!("a reserved value under local tables only is not read here");
        };
        assert!(text.contains("only local tables"), "{text}");
    }
}
