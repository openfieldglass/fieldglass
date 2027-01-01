//! The element type of a Zarr array, in both editions' spellings.
//!
//! Zarr v2 states it as a NumPy dtype string — `"<f4"`, `">i2"`, `"|u1"` —
//! whose first character is the byte order and whose remainder is a kind letter
//! and a width in bytes. Zarr v3 states it as a name — `"float32"`,
//! `"int16"`, `"uint8"` — and carries the byte order separately, in the `bytes`
//! codec's `endian` configuration.
//!
//! The two spellings meet here because everything downstream — the width a
//! shuffle filter transposes by, the number of elements a chunk holds, the
//! conversion to `f64` — is the same question in either edition.
//!
//! **Only the fixed-width numeric types are decoded.** Zarr's dtype vocabulary
//! also covers structured records, datetimes, fixed-length strings and complex
//! numbers; each is a different question about what a *value* even is, and a
//! reader that guessed would hand a host numbers that are not the array's. They
//! are named in the error rather than silently mis-decoded.

use fieldglass_core::FieldglassError;
use fieldglass_core::error::counted;
use fieldglass_core::quoted;

/// The byte order of a multi-byte element as it is stored.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endian {
    /// Least-significant byte first — `<` in a NumPy dtype string, `"little"`
    /// in a v3 `bytes` codec.
    Little,
    /// Most-significant byte first — `>` in a NumPy dtype string, `"big"` in a
    /// v3 `bytes` codec.
    Big,
}

impl Endian {
    /// The order this build's `f64::from_le_bytes` family reads natively.
    ///
    /// Not a constant: the decode has to byte-swap when the stored order and
    /// the host's disagree, and the workspace cross-compiles to targets of both
    /// orders.
    #[must_use]
    pub const fn native() -> Self {
        if cfg!(target_endian = "little") {
            Self::Little
        } else {
            Self::Big
        }
    }
}

/// What kind of number an element is, once its bytes are in host order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScalarKind {
    /// A one-byte boolean: 0 is false, anything else true (NumPy `b1`).
    Bool,
    /// Two's-complement signed integer.
    Int,
    /// Unsigned integer.
    Uint,
    /// IEEE 754 binary floating point.
    Float,
}

/// One array's element type: a kind, a width, and (for multi-byte widths) an
/// order.
///
/// A single-byte type has no order to state, so [`endian`](Self::endian) is
/// `None` there rather than an arbitrary choice — which is also what a v2
/// dtype string spells with `|`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DType {
    /// Whether the element is a boolean, an integer, or a float.
    pub kind: ScalarKind,
    /// The element's width in bytes: 1, 2, 4 or 8.
    pub size: usize,
    /// The stored byte order, or `None` for a one-byte element.
    pub endian: Option<Endian>,
}

impl DType {
    /// The type's v3 `data_type` name, as a finding names it: `int16`,
    /// `float32`, `bool`.
    pub(crate) fn v3_name(self) -> &'static str {
        match (self.kind, self.size) {
            (ScalarKind::Bool, _) => "bool",
            (ScalarKind::Int, 1) => "int8",
            (ScalarKind::Int, 2) => "int16",
            (ScalarKind::Int, 4) => "int32",
            (ScalarKind::Int, _) => "int64",
            (ScalarKind::Uint, 1) => "uint8",
            (ScalarKind::Uint, 2) => "uint16",
            (ScalarKind::Uint, 4) => "uint32",
            (ScalarKind::Uint, _) => "uint64",
            (ScalarKind::Float, 4) => "float32",
            (ScalarKind::Float, _) => "float64",
        }
    }

    /// Parse a Zarr v2 (NumPy) dtype string: an order character, a kind letter,
    /// and a width.
    ///
    /// The order character is required — NumPy writes one for every dtype,
    /// using `|` for the widths where it has no meaning — so a string missing
    /// it is a malformed `.zarray` rather than a defaulting opportunity.
    pub fn parse_v2(spec: &str) -> Result<Self, FieldglassError> {
        let mut chars = spec.chars();
        let order = chars
            .next()
            .ok_or_else(|| FieldglassError::Parse("empty Zarr v2 dtype string".to_string()))?;
        let kind_char = chars.next().ok_or_else(|| {
            FieldglassError::Parse(format!(
                "Zarr v2 dtype {spec} states no kind",
                spec = quoted(spec)
            ))
        })?;
        // A character the v2 spec defines in neither place makes a damaged
        // `.zarray`, whatever else the string says, so that is checked before
        // either is refused as a type this reader does not read (#1061). The
        // spec's byte orders are `<`, `>` and `|`; `=` is NumPy's, below. Its
        // kinds are `b`, `i`, `u`, `f`, `c`, `m`, `M`, `S`, `U` and `V`, and
        // NumPy writes `O` for an object array.
        if !matches!(order, '<' | '>' | '|' | '=') {
            return Err(FieldglassError::Parse(format!(
                "Zarr v2 dtype {spec} states byte order {order}, which the v2 spec \
                 does not define (it defines <, > and |)",
                spec = quoted(spec),
                order = quoted(&order.to_string())
            )));
        }
        if !matches!(
            kind_char,
            'b' | 'i' | 'u' | 'f' | 'c' | 'm' | 'M' | 'S' | 'U' | 'V' | 'O'
        ) {
            return Err(FieldglassError::Parse(format!(
                "Zarr v2 dtype {spec} states kind {kind_char}, which the v2 spec does \
                 not define",
                spec = quoted(spec),
                kind_char = quoted(&kind_char.to_string())
            )));
        }
        // A datetime (`M`) or timedelta (`m`) carries its unit after the
        // width, `<M8[ns]`, which the spec allows; only the width is read.
        let rest = chars.as_str();
        let rest = match (kind_char, rest.split_once('[')) {
            ('m' | 'M', Some((width, unit))) => {
                // The unit is `[ns]`: one non-empty name, with no bracket
                // inside it. Anything else is a damaged dtype string.
                match unit.strip_suffix(']') {
                    Some(name) if !name.is_empty() && !name.contains(['[', ']']) => width,
                    _ => {
                        return Err(FieldglassError::Parse(format!(
                            "Zarr v2 dtype {spec} has a malformed datetime unit (it \
                             needs one non-empty name in a single pair of brackets)",
                            spec = quoted(spec)
                        )));
                    }
                }
            }
            _ => rest,
        };
        let width: usize = rest.parse().map_err(|_| {
            FieldglassError::Parse(format!(
                "Zarr v2 dtype {spec} states no element width",
                spec = quoted(spec)
            ))
        })?;

        let kind = match kind_char {
            'b' => ScalarKind::Bool,
            'i' => ScalarKind::Int,
            'u' => ScalarKind::Uint,
            'f' => ScalarKind::Float,
            other => {
                return Err(FieldglassError::UnsupportedSection(format!(
                    "Zarr dtype kind {other} (in {spec}) is not a fixed-width number \
                     (only b, i, u and f are decoded)",
                    other = quoted(&other.to_string()),
                    spec = quoted(spec)
                )));
            }
        };
        let endian = match order {
            '<' => Some(Endian::Little),
            '>' => Some(Endian::Big),
            // NumPy writes `|` for a type with no byte order, and `=` for
            // "whatever the writer's host was". `=` in a stored file is
            // ambiguous by construction, so it is refused rather than guessed.
            // Refused as a dtype this reader does not read, not as damage:
            // NumPy, and so zarr-python, reads `=` as the reader's own order
            // (#1061).
            '|' => None,
            other => {
                return Err(FieldglassError::UnsupportedSection(format!(
                    "Zarr v2 dtype {spec} states byte order {other}, which names no \
                     definite order",
                    spec = quoted(spec),
                    other = quoted(&other.to_string())
                )));
            }
        };
        Self::assemble(kind, width, endian, spec)
    }

    /// Parse a Zarr v3 `data_type` name. The order is not part of it; it comes
    /// from the `bytes` codec and is applied with [`with_endian`](Self::with_endian).
    pub fn parse_v3(name: &str) -> Result<Self, FieldglassError> {
        let (kind, width) = match name {
            "bool" => (ScalarKind::Bool, 1),
            "int8" => (ScalarKind::Int, 1),
            "int16" => (ScalarKind::Int, 2),
            "int32" => (ScalarKind::Int, 4),
            "int64" => (ScalarKind::Int, 8),
            "uint8" => (ScalarKind::Uint, 1),
            "uint16" => (ScalarKind::Uint, 2),
            "uint32" => (ScalarKind::Uint, 4),
            "uint64" => (ScalarKind::Uint, 8),
            "float32" => (ScalarKind::Float, 4),
            "float64" => (ScalarKind::Float, 8),
            other => {
                return Err(FieldglassError::UnsupportedSection(format!(
                    "Zarr v3 data_type {other} is not a fixed-width number (float16, \
                     complex, string, and the extension types are not decoded)",
                    other = quoted(other)
                )));
            }
        };
        // A v3 array states its order in the `bytes` codec; until that is read
        // a multi-byte type has none. `little` is the near-universal case and
        // the codec chain overwrites this, so the placeholder never survives a
        // real array — `decode` refuses a multi-byte v3 array with no `bytes`
        // codec rather than falling back to it.
        Self::assemble(kind, width, (width > 1).then_some(Endian::Little), name)
    }

    /// The same type with its byte order replaced, which is how a v3 `bytes`
    /// codec's `endian` reaches the element type.
    #[must_use]
    pub fn with_endian(mut self, endian: Endian) -> Self {
        if self.size > 1 {
            self.endian = Some(endian);
        }
        self
    }

    fn assemble(
        kind: ScalarKind,
        width: usize,
        endian: Option<Endian>,
        spelling: &str,
    ) -> Result<Self, FieldglassError> {
        if !matches!(width, 1 | 2 | 4 | 8) {
            return Err(FieldglassError::UnsupportedSection(format!(
                "Zarr dtype {spelling} is {width} bytes wide; only 1, 2, 4 and 8 are decoded",
                spelling = quoted(spelling)
            )));
        }
        if kind == ScalarKind::Float && width < 4 {
            return Err(FieldglassError::UnsupportedSection(format!(
                "Zarr dtype {spelling} is a {}-byte float; float16 is not decoded",
                width,
                spelling = quoted(spelling)
            )));
        }
        if kind == ScalarKind::Bool && width != 1 {
            return Err(FieldglassError::Parse(format!(
                "Zarr dtype {spelling} is a {width}-byte boolean, which NumPy does not define",
                spelling = quoted(spelling)
            )));
        }
        Ok(Self {
            kind,
            size: width,
            // A one-byte element has no order whatever the string said.
            endian: if width > 1 { endian } else { None },
        })
    }

    /// How many whole elements a buffer of `len` bytes holds.
    #[must_use]
    pub const fn elements_in(&self, len: usize) -> usize {
        len / self.size
    }

    /// Read a chunk's raw bytes as numbers.
    ///
    /// The buffer must be a whole number of elements: a partial trailing
    /// element means the codec chain produced the wrong length, which is a
    /// decode failure rather than something to truncate silently.
    ///
    /// Integers wider than 53 bits do not all survive the conversion to `f64`,
    /// which is what the whole render and analysis surface takes. That is a
    /// real, documented loss rather than a hidden one: an `int64` count past
    /// 2^53 rounds. Nothing in this crate is the right place to fix it — the
    /// host's value type is `f64` — so it is stated here and nowhere else.
    pub fn read_values(&self, bytes: &[u8]) -> Result<Vec<f64>, FieldglassError> {
        if !bytes.len().is_multiple_of(self.size) {
            return Err(FieldglassError::Parse(format!(
                "decoded chunk is {counted_a}, not a whole number of {}-byte elements",
                self.size,
                counted_a = counted(bytes.len(), "byte")
            )));
        }
        let big = self.endian == Some(Endian::Big);
        let mut out = Vec::with_capacity(self.elements_in(bytes.len()));
        for raw in bytes.chunks_exact(self.size) {
            // One owned array per element, ordered to the host, so the
            // `from_*_bytes` calls below need no per-order duplication.
            let mut buf = [0u8; 8];
            buf[..self.size].copy_from_slice(raw);
            if big {
                buf[..self.size].reverse();
            }
            out.push(match (self.kind, self.size) {
                (ScalarKind::Bool, _) => f64::from(u8::from(buf[0] != 0)),
                (ScalarKind::Uint, 1) => f64::from(buf[0]),
                (ScalarKind::Uint, 2) => f64::from(u16::from_le_bytes([buf[0], buf[1]])),
                (ScalarKind::Uint, 4) => {
                    f64::from(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]))
                }
                (ScalarKind::Uint, _) => u64::from_le_bytes(buf) as f64,
                (ScalarKind::Int, 1) => f64::from(buf[0] as i8),
                (ScalarKind::Int, 2) => f64::from(i16::from_le_bytes([buf[0], buf[1]])),
                (ScalarKind::Int, 4) => {
                    f64::from(i32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]))
                }
                (ScalarKind::Int, _) => i64::from_le_bytes(buf) as f64,
                (ScalarKind::Float, 4) => {
                    f64::from(f32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]))
                }
                (ScalarKind::Float, _) => f64::from_le_bytes(buf),
            });
        }
        Ok(out)
    }
}

impl DType {
    /// [`read_values`](Self::read_values), with each element that is one
    /// of `sentinels` read as missing: for a 64-bit integer, compared as
    /// the integer it is stored as, before it is widened to `f64`, where
    /// two integers past 2^53 may be one number (#2772). An element of any
    /// other type is read as `read_values` reads it, and none is missing:
    /// `sentinels` holds none for such a type.
    #[cfg(feature = "codecs")]
    pub(crate) fn read_masked(
        &self,
        bytes: &[u8],
        sentinels: &fieldglass_core::array::ExactSentinels,
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        if self.size != 8 || !matches!(self.kind, ScalarKind::Int | ScalarKind::Uint) {
            return Ok(self.read_values(bytes)?.into_iter().map(Some).collect());
        }
        if !bytes.len().is_multiple_of(self.size) {
            // The same refusal `read_values` gives.
            return self.read_values(bytes).map(|_| Vec::new());
        }
        let big = self.endian == Some(Endian::Big);
        let signed = self.kind == ScalarKind::Int;
        Ok(bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|&raw| {
                let bits = if big {
                    u64::from_be_bytes(raw)
                } else {
                    u64::from_le_bytes(raw)
                };
                let value = if signed {
                    bits as i64 as f64
                } else {
                    bits as f64
                };
                (!sentinels.contains_bits(bits)).then_some(value)
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_numpy_spellings_zarr_python_writes() {
        assert_eq!(
            DType::parse_v2("<f4").unwrap(),
            DType {
                kind: ScalarKind::Float,
                size: 4,
                endian: Some(Endian::Little)
            }
        );
        assert_eq!(
            DType::parse_v2(">i2").unwrap(),
            DType {
                kind: ScalarKind::Int,
                size: 2,
                endian: Some(Endian::Big)
            }
        );
        // A one-byte element has no order, and `|` is how NumPy spells that.
        assert_eq!(
            DType::parse_v2("|u1").unwrap(),
            DType {
                kind: ScalarKind::Uint,
                size: 1,
                endian: None
            }
        );
        assert_eq!(DType::parse_v2("|b1").unwrap().kind, ScalarKind::Bool);
    }

    /// The two editions' spellings have to land on the same type, or a v3 store
    /// and a v2 store of the same array would decode differently.
    #[test]
    fn the_two_editions_agree_on_the_same_element_type() {
        for (v2, v3) in [
            ("<f4", "float32"),
            ("<f8", "float64"),
            ("<i2", "int16"),
            ("<u4", "uint32"),
            ("|u1", "uint8"),
            ("|b1", "bool"),
        ] {
            assert_eq!(
                DType::parse_v2(v2).unwrap(),
                DType::parse_v3(v3).unwrap(),
                "{v2} and {v3} name the same element type"
            );
        }
    }

    /// `=` means "the writer's native order", which a stored file cannot
    /// answer. Guessing little-endian would be right nearly always and silently
    /// wrong on the file that mattered.
    #[test]
    fn refuses_a_dtype_whose_order_is_the_writers_own() {
        let err = DType::parse_v2("=f4").unwrap_err();
        assert!(
            matches!(&err, FieldglassError::UnsupportedSection(m) if m.contains("no definite order")),
            "got {err:?}"
        );
    }

    #[test]
    fn refuses_the_types_that_are_not_fixed_width_numbers() {
        for spec in ["<c8", "<M8", "|S8", "<f2"] {
            assert!(
                DType::parse_v2(spec).is_err(),
                "{spec} must not be decoded as a number"
            );
        }
        assert!(DType::parse_v3("float16").is_err());
        assert!(DType::parse_v3("complex64").is_err());
        assert!(DType::parse_v3("string").is_err());
    }

    /// The v2 spec's byte orders are `<`, `>` and `|`, and its kinds `b`, `i`,
    /// `u`, `f`, `c`, `m`, `M`, `S`, `U`, `V` (and `O` for objects). A kind
    /// in that list this reader does not decode, or NumPy's `=`, is a valid
    /// dtype not read here. Any other character is a damaged `.zarray`
    /// (#1061).
    #[test]
    fn a_dtype_the_spec_does_not_define_is_damage() {
        for spec in [
            "<c8", "<m8", "<M8", "<M8[ns]", "<m8[s]", ">M8[D]", "|S8", "<U4", "|V8", "=f4",
        ] {
            let err = DType::parse_v2(spec).unwrap_err();
            assert!(
                matches!(err, FieldglassError::UnsupportedSection(_)),
                "{spec}: {err:?}"
            );
        }
        for (spec, needle) in [
            ("<x4", "kind \"x\""),
            ("!f4", "byte order \"!\""),
            ("ff4", "byte order \"f\""),
            // Damage wins over a kind or order that is only not read.
            ("!c8", "byte order \"!\""),
            ("=x4", "kind \"x\""),
        ] {
            let err = DType::parse_v2(spec).unwrap_err();
            assert!(
                matches!(&err, FieldglassError::Parse(m) if m.contains(needle)),
                "{spec}: {err:?}"
            );
        }
    }

    /// A datetime or timedelta unit is one non-empty name in a single pair of
    /// brackets. Anything else is a damaged dtype string, not a type that is
    /// valid and not read (#1061).
    #[test]
    fn a_malformed_datetime_unit_is_damage() {
        for spec in [
            "<M8[]",
            "<M8[n]s]",
            "<M8[ns][x]",
            "<m8[[s]",
            "<M8[ns",
            "<m8[]]",
            "<M8[s]]",
        ] {
            let err = DType::parse_v2(spec).unwrap_err();
            assert!(
                matches!(&err, FieldglassError::Parse(m) if m.contains("datetime unit")),
                "{spec}: {err:?}"
            );
        }
    }

    /// Byte order is applied on read, not assumed. The same four bytes are two
    /// different numbers under the two orders.
    #[test]
    fn byte_order_is_honored_on_read() {
        let bytes = 1.0f32.to_le_bytes();
        let le = DType::parse_v2("<f4").unwrap().read_values(&bytes).unwrap();
        let be = DType::parse_v2(">f4").unwrap().read_values(&bytes).unwrap();
        assert_eq!(le, vec![1.0]);
        assert_ne!(be, vec![1.0]);
        assert_eq!(
            DType::parse_v2(">f4")
                .unwrap()
                .read_values(&1.0f32.to_be_bytes())
                .unwrap(),
            vec![1.0]
        );
    }

    /// Signedness is not cosmetic: the same byte is 255 or −1.
    #[test]
    fn signedness_changes_the_value() {
        assert_eq!(
            DType::parse_v2("|u1")
                .unwrap()
                .read_values(&[0xFF])
                .unwrap(),
            vec![255.0]
        );
        assert_eq!(
            DType::parse_v2("|i1")
                .unwrap()
                .read_values(&[0xFF])
                .unwrap(),
            vec![-1.0]
        );
    }

    /// A trailing partial element means the codec chain produced the wrong
    /// length. Truncating would hand the host a chunk one element short and say
    /// nothing.
    #[test]
    fn refuses_a_buffer_that_is_not_whole_elements() {
        let err = DType::parse_v2("<f4")
            .unwrap()
            .read_values(&[0, 1, 2])
            .unwrap_err();
        assert!(matches!(err, FieldglassError::Parse(_)), "got {err:?}");
    }

    /// Each stored 64-bit integer compared as stored, in either byte order
    /// (#2772), and any other type read as `read_values` reads it.
    #[cfg(feature = "codecs")]
    #[test]
    #[allow(clippy::cast_precision_loss, reason = "as a read widens them")]
    fn a_wide_sentinel_is_compared_as_the_integer_stored() {
        use fieldglass_core::array::{Attribute, CfUnpacking, ElementType};
        let sentinels = |element_type: ElementType, stated: &str| {
            CfUnpacking::exact_sentinels(
                &element_type,
                &[Attribute::text("missing_value", stated)],
                |_, _| None,
            )
        };
        let signed = sentinels(ElementType::Int(64), "9223372036854775807");
        let values = [i64::MAX, i64::MAX - 1, -1];
        let want = [None, Some((i64::MAX - 1) as f64), Some(-1.0)];
        let le: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        let be: Vec<u8> = values.iter().flat_map(|v| v.to_be_bytes()).collect();
        let little = DType::parse_v2("<i8").unwrap();
        let big = DType::parse_v2(">i8").unwrap();
        assert_eq!(little.read_masked(&le, &signed).unwrap(), want);
        assert_eq!(big.read_masked(&be, &signed).unwrap(), want);
        // A `uint64`'s bits are the integer itself.
        let unsigned = sentinels(ElementType::Uint(64), "18446744073709551615");
        let values = [u64::MAX, u64::MAX - 1];
        let be: Vec<u8> = values.iter().flat_map(|v| v.to_be_bytes()).collect();
        assert_eq!(
            DType::parse_v2(">u8")
                .unwrap()
                .read_masked(&be, &unsigned)
                .unwrap(),
            [None, Some((u64::MAX - 1) as f64)]
        );
        // A `float64` is read as it is, whatever the sentinels.
        let doubles: Vec<u8> = [1.5_f64, -2.0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        assert_eq!(
            DType::parse_v2("<f8")
                .unwrap()
                .read_masked(&doubles, &signed)
                .unwrap(),
            [Some(1.5), Some(-2.0)]
        );
        // A chunk of no whole number of elements is refused, as
        // `read_values` refuses it.
        assert!(little.read_masked(&le[..9], &signed).is_err());
    }
}
