//! GDAL's per-band metadata in the `GDAL_METADATA` tag (42112), read as GDAL
//! 3.12 reads it (`GTiffDataset::LoadMetadata`, #1980).
//!
//! The tag holds a small XML document:
//!
//! ```text
//! <GDALMetadata>
//!   <Item name="SCALE" sample="0" role="scale">0.01</Item>
//!   <Item name="OFFSET" sample="0" role="offset">273.15</Item>
//!   <Item name="UNITTYPE" sample="0" role="unittype">K</Item>
//!   <Item name="DESCRIPTION" sample="0" role="description">air temperature</Item>
//! </GDALMetadata>
//! ```
//!
//! An `Item` whose `sample` is a band, counted from 0, and whose `role` is
//! `scale`, `offset`, `unittype` or `description` sets that band's value.
//! Everything else in the tag (dataset metadata, other roles) is not read
//! here; it stays in [`Ifd::gdal_metadata`](crate::Ifd::gdal_metadata).
//!
//! GDAL's rules, followed here:
//!
//! - names compare without regard to case, and the first top-level
//!   `GDALMetadata` element is the one read;
//! - an item's value is its text only when the text is its one child, so an
//!   item with a comment or an element in it has none; the text starts at
//!   its first character that is not white space;
//! - `sample` is read as C's `atoi` reads it (so text that isn't a number
//!   is band 0), and an item past the last band is skipped;
//! - a scale, offset, units or description item whose `sample` is not
//!   wholly the band it states (`x`, `1.9`, `1,000`, whose comma is no
//!   decimal mark in the C locale), or that names no band (`99`,
//!   `-2`), is listed among the file's problems, naming the band it is
//!   given to, if any; another spelling of the band (` 1`, `+1`, `01`,
//!   `1.0`) is not;
//! - an item in the `IMAGE_STRUCTURE` domain is skipped, unless it is one of
//!   the keys GDAL reads there (`OVERVIEW_RESAMPLING`, `INTERLEAVE`, and a
//!   few for WebP, LERC and JPEG XL images); an item in any other domain is
//!   read like one in none, as GDAL reads it;
//! - a scale or an offset is read as GDAL's `CPLAtofM` reads it: the
//!   longest number at the front of the text, with a comma as the decimal
//!   mark when one comes before any point, and `1.#QNAN` as NaN;
//! - a later item for the same band and role wins;
//! - GDAL decodes the XML escapes twice, once parsing and once more on the
//!   value, and so does this.
//!
//! GDAL's XML parser reads past three faults, and so does this, listing each
//! among the file's problems: an end tag whose name differs from its start
//! tag's only in case, an attribute value with no quotes (read as GDAL reads
//! it: one character, then letters, digits and `-_.:`, not unescaped), and
//! text outside the root element. A tag that is otherwise not well-formed
//! XML is ignored whole, as GDAL ignores it, and listed among the file's
//! problems.
//!
//! Two places this reads differently from GDAL, where GDAL's reading is a
//! defect: an escape that names no character (`&bogus;`) is kept as it is
//! written, where GDAL cuts the text short at it; and a `sample` past the
//! range of a C `int` (`4294967296`) is past every band and skipped, and
//! listed, where GDAL wraps it (to band 0). The band GDAL wraps to is the
//! low 32 bits of `strtol`'s reading on a 64-bit C `long` (Linux and
//! macOS); on Windows, whose `long` is 32 bits, `strtol` saturates there
//! instead.
//!
//! No XML crate: this is a reader for the one shape GDAL writes, with no
//! recursion, in time and memory in proportion to the document's length.
//! The bands are kept in a map, so an item costs no more however many bands
//! the image has.

use std::collections::BTreeMap;

use crate::decode::{number_read, states_integer};

/// What GDAL's `GDAL_METADATA` tag says about one band: its scale, offset,
/// units and description. See [`Ifd::band_metadata`](crate::Ifd::band_metadata).
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct BandMetadata {
    scale: Option<f64>,
    offset: Option<f64>,
    units: Option<String>,
    description: Option<String>,
}

/// A band the tag says nothing of.
pub(crate) static EMPTY: BandMetadata = BandMetadata {
    scale: None,
    offset: None,
    units: None,
    description: None,
};

impl BandMetadata {
    /// The scale a stored value is multiplied by, when the tag states one
    /// (role `scale`). GDAL reads a band without one as 1.
    #[must_use]
    pub fn scale(&self) -> Option<f64> {
        self.scale
    }

    /// The offset added after scaling, when the tag states one (role
    /// `offset`). GDAL reads a band without one as 0.
    #[must_use]
    pub fn offset(&self) -> Option<f64> {
        self.offset
    }

    /// The units, as written (role `unittype`), which may be empty.
    #[must_use]
    pub fn units(&self) -> Option<&str> {
        self.units.as_deref()
    }

    /// The band's description, as written (role `description`).
    #[must_use]
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// Whether the tag says nothing about the band.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == EMPTY
    }
}

/// What a `GDAL_METADATA` document says of the bands, and the faults read
/// past to say it.
#[derive(Debug, Default)]
pub(crate) struct Metadata {
    /// By band, only the bands it says something about.
    pub(crate) bands: BTreeMap<u16, BandMetadata>,
    /// Each fault GDAL reads past that the document has, in words, once per
    /// kind.
    pub(crate) repairs: Vec<String>,
    /// The scales and offsets read as other than they state, by band, a
    /// band's scale before its offset.
    pub(crate) misread: Vec<Misread>,
    /// The items whose `sample` is not read as the band it states, or names
    /// no band, in document order.
    pub(crate) placed: Vec<Placed>,
}

/// An item of a role read here whose `sample` GDAL does not read as the
/// band it states, or that names no band of the image. One given to a band
/// is kept only while it still sets that band's value: a later item for the
/// band and role drops it, as it replaces its value.
#[derive(Debug, PartialEq)]
pub(crate) struct Placed {
    /// What the item gives, in words: `a scale`, `an offset`, `units` or
    /// `a description`.
    pub(crate) what: &'static str,
    /// The `sample` text, unescaped once.
    pub(crate) text: String,
    pub(crate) placement: Placement,
}

/// Where an item's `sample` puts its value.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Placement {
    /// Not wholly a band number; GDAL reads it as this band, which is given
    /// the value.
    Band(u16),
    /// Not wholly a band number; GDAL reads it as -1, the dataset, so no
    /// band is given the value.
    Dataset,
    /// GDAL reads it as `read`, which is no band of the image and not the
    /// dataset, so the item is skipped, as GDAL skips it. `stated` when the
    /// text is that number as written.
    NoBand { read: i64, stated: bool },
    /// Past a C `int`: skipped here, where GDAL wraps it to `wrapped`.
    PastInt { wrapped: i32 },
}

/// A scale or an offset GDAL reads as other than its text states.
#[derive(Debug, PartialEq)]
pub(crate) struct Misread {
    pub(crate) band: u16,
    /// `scale` or `offset`.
    pub(crate) role: &'static str,
    pub(crate) text: String,
    /// How the reading differs, in words that follow the text.
    pub(crate) why: &'static str,
    /// The value GDAL reads.
    pub(crate) used: f64,
}

/// The misread values still standing, by band, and `false` for the scale,
/// `true` for the offset.
type Misreads = BTreeMap<(u16, bool), Misread>;

/// The [`Placed`] items so far, in document order, with `None` for one a
/// later item replaced, and where each band's standing one is, by band and
/// role.
#[derive(Default)]
struct Placements {
    items: Vec<Option<Placed>>,
    standing: BTreeMap<(u16, &'static str), usize>,
}

impl Placements {
    /// An item that names no band, or whose band is `band` and is given the
    /// value, which takes the place of the band's standing one.
    fn push(&mut self, placed: Placed) {
        if let Placement::Band(band) = placed.placement {
            self.standing.insert((band, placed.what), self.items.len());
        }
        self.items.push(Some(placed));
    }

    /// A later item gives `band` a value, so the item that gave it one
    /// before has no effect left to say.
    fn replaced(&mut self, band: u16, what: &'static str) {
        if let Some(i) = self.standing.remove(&(band, what)) {
            self.items[i] = None;
        }
    }
}

/// One step through the document.
#[derive(Debug, PartialEq)]
enum Event {
    /// An element's start, with its attributes (names as written, values
    /// unescaped once), and whether it closes itself.
    Start {
        name: String,
        attributes: Vec<(String, String)>,
        empty: bool,
    },
    /// An element's end.
    End,
    /// Text, unescaped once. Text that is only white space is not an event,
    /// as GDAL's parser keeps none.
    Text(String),
    /// A comment, processing instruction or declaration inside an element:
    /// a child GDAL keeps, which is not text.
    Other,
}

/// The faults GDAL's parser reads past, each noted once.
#[derive(Default)]
struct Repairs {
    case: bool,
    unquoted: bool,
    outside: bool,
    notes: Vec<String>,
}

impl Repairs {
    fn note(flag: &mut bool, notes: &mut Vec<String>, note: impl FnOnce() -> String) {
        if !*flag {
            *flag = true;
            notes.push(note());
        }
    }

    fn outside(&mut self) {
        Self::note(&mut self.outside, &mut self.notes, || {
            "text outside the root element is skipped".to_owned()
        });
    }
}

/// The XML escapes: the five named ones and numeric character references.
/// An `&` that starts none of them is kept as it is.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        // An escape is short: its `;` is looked for in the next 12 bytes
        // only, so text of many `&` and no `;` reads in linear time.
        let decoded = rest
            .bytes()
            .take(13)
            .position(|b| b == b';')
            .and_then(|end| {
                let entity = &rest[1..end];
                let c = match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    _ => entity
                        .strip_prefix("#x")
                        .or_else(|| entity.strip_prefix("#X"))
                        .map(|hex| u32::from_str_radix(hex, 16))
                        .or_else(|| entity.strip_prefix('#').map(str::parse::<u32>))
                        .and_then(Result::ok)
                        .and_then(char::from_u32),
                };
                c.map(|c| (c, end))
            });
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether `c` may be in an element or attribute name.
fn name_char(c: char) -> bool {
    !c.is_whitespace() && !matches!(c, '<' | '>' | '/' | '=' | '"' | '\'' | '?' | '!')
}

/// White space as C's `isspace` has it, which GDAL skips before text.
fn c_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

/// The document as events, its tags checked to match, or why it is not
/// well-formed.
fn events(text: &str, repairs: &mut Repairs) -> Result<Vec<Event>, String> {
    let mut out = Vec::new();
    let mut open: Vec<String> = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let Some(at) = rest.find('<') else {
            push_text(&mut out, rest, &open, repairs);
            break;
        };
        push_text(&mut out, &rest[..at], &open, repairs);
        rest = &rest[at..];
        // A comment, processing instruction or declaration: `skip` is the
        // text after it.
        let skip = if let Some(body) = rest.strip_prefix("<!--") {
            &body[body.find("-->").ok_or("a comment is not closed")? + 3..]
        } else if let Some(body) = rest.strip_prefix("<![CDATA[") {
            let end = body.find("]]>").ok_or("a CDATA section is not closed")?;
            if open.is_empty() {
                repairs.outside();
            } else {
                out.push(Event::Text(body[..end].to_owned()));
            }
            rest = &body[end + 3..];
            continue;
        } else if let Some(body) = rest.strip_prefix("<?") {
            let end = body
                .find("?>")
                .ok_or("a processing instruction is not closed")?;
            &body[end + 2..]
        } else if let Some(body) = rest.strip_prefix("<!") {
            &body[body.find('>').ok_or("a declaration is not closed")? + 1..]
        } else if let Some(body) = rest.strip_prefix("</") {
            let end = body.find('>').ok_or("an end tag is not closed")?;
            let name = body[..end].trim_end();
            match open.pop() {
                Some(started) if started == name => {}
                Some(started) if started.eq_ignore_ascii_case(name) => {
                    Repairs::note(&mut repairs.case, &mut repairs.notes, || {
                        format!("</{name}> closes <{started}>, its name in another case")
                    });
                }
                Some(started) => return Err(format!("</{name}> closes <{started}>")),
                None => return Err(format!("</{name}> closes nothing")),
            }
            out.push(Event::End);
            rest = &body[end + 1..];
            continue;
        } else {
            let (start, after) = start_tag(&rest[1..], repairs)?;
            if let Event::Start {
                name, empty: false, ..
            } = &start
            {
                open.push(name.clone());
            }
            out.push(start);
            rest = after;
            continue;
        };
        // A child of the element it is in; nothing outside one.
        if !open.is_empty() {
            out.push(Event::Other);
        }
        rest = skip;
    }
    match open.last() {
        Some(name) => Err(format!("<{name}> is not closed")),
        None => Ok(out),
    }
}

/// Text between tags: kept inside an element from its first character that
/// is not white space, skipped and noted outside one.
fn push_text(out: &mut Vec<Event>, text: &str, open: &[String], repairs: &mut Repairs) {
    let text = text.trim_start_matches(c_space);
    if text.is_empty() {
        return;
    }
    if open.is_empty() {
        repairs.outside();
        return;
    }
    out.push(Event::Text(unescape(text)));
}

/// One start tag, `text` just past its `<`: the event, and the text after
/// its `>`.
fn start_tag<'a>(text: &'a str, repairs: &mut Repairs) -> Result<(Event, &'a str), String> {
    let name_len = text
        .char_indices()
        .find(|&(_, c)| !name_char(c))
        .map_or(text.len(), |(at, _)| at);
    if name_len == 0 {
        return Err("a `<` starts no tag".into());
    }
    let name = text[..name_len].to_owned();
    let mut rest = &text[name_len..];
    let mut attributes = Vec::new();
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix("/>") {
            let start = Event::Start {
                name,
                attributes,
                empty: true,
            };
            return Ok((start, after));
        }
        if let Some(after) = rest.strip_prefix('>') {
            let start = Event::Start {
                name,
                attributes,
                empty: false,
            };
            return Ok((start, after));
        }
        let key_len = rest
            .char_indices()
            .find(|&(_, c)| !name_char(c))
            .map_or(rest.len(), |(at, _)| at);
        if key_len == 0 {
            return Err(format!("<{name}> is not closed"));
        }
        let key = rest[..key_len].to_owned();
        rest = rest[key_len..].trim_start();
        rest = rest
            .strip_prefix('=')
            .ok_or_else(|| format!("attribute {key} of <{name}> has no value"))?
            .trim_start();
        let mut chars = rest.chars();
        let first = chars
            .next()
            .ok_or_else(|| format!("attribute {key} of <{name}> has no value"))?;
        if matches!(first, '"' | '\'') {
            let body = &rest[1..];
            let end = body
                .find(first)
                .ok_or_else(|| format!("attribute {key} of <{name}> is not closed"))?;
            attributes.push((key, unescape(&body[..end])));
            rest = &body[end + 1..];
            continue;
        }
        // No quotes. GDAL reads a token: any one character but the end of
        // a tag and `=`, then letters, digits and `-_.:`.
        if first == '>' || first == '=' || (matches!(first, '/' | '?') && chars.next() == Some('>'))
        {
            return Err(format!("attribute {key} of <{name}> has no value"));
        }
        let tail = &rest[first.len_utf8()..];
        let len = first.len_utf8()
            + tail
                .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':')))
                .unwrap_or(tail.len());
        Repairs::note(&mut repairs.unquoted, &mut repairs.notes, || {
            format!("attribute {key} of <{name}> has no quotes")
        });
        attributes.push((key, rest[..len].to_owned()));
        rest = &rest[len..];
    }
}

/// C's `atoi` before its cast to `int`, which is `strtol` on a 64-bit
/// `long`: leading whitespace, a sign, then digits, 0 when there are none;
/// saturated at `i64::MAX`, or `i64::MIN` when negative, as `strtol` is.
fn atoi(text: &str) -> i64 {
    let text = text.trim_start_matches(c_space);
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    // Built toward its sign, so `i64::MIN` is reached rather than lost.
    digits
        .bytes()
        .take_while(u8::is_ascii_digit)
        .fold(0i64, |n, d| {
            let d = i64::from(d - b'0');
            let n = n.saturating_mul(10);
            if negative {
                n.saturating_sub(d)
            } else {
                n.saturating_add(d)
            }
        })
}

/// The per-band metadata of a `GDAL_METADATA` document for an image of
/// `bands` bands compressed with `compression`, and the faults read past.
///
/// # Errors
///
/// Why the document is not well-formed XML; GDAL then reads none of it.
pub(crate) fn read(text: &str, bands: u16, compression: u16) -> Result<Metadata, String> {
    let mut misread = Misreads::new();
    let mut placed = Placements::default();
    let mut repairs = Repairs::default();
    let events = events(text, &mut repairs)?;
    let mut out = BTreeMap::new();
    let mut depth = 0usize;
    // Where the `GDALMetadata` root is: GDAL reads the first top-level
    // element of that name and no other.
    let mut in_root = false;
    let mut seen_root = false;
    for (i, event) in events.iter().enumerate() {
        match event {
            Event::Start {
                name,
                attributes,
                empty,
            } => {
                if depth == 0 && !seen_root && name.eq_ignore_ascii_case("GDALMetadata") {
                    seen_root = true;
                    in_root = !empty;
                } else if depth == 1 && in_root && name.eq_ignore_ascii_case("Item") {
                    // The item's value: its one child, when that is text.
                    let value = match (empty, events.get(i + 1), events.get(i + 2)) {
                        (false, Some(Event::Text(text)), Some(Event::End)) => Some(text.as_str()),
                        _ => None,
                    };
                    item(
                        &mut out,
                        (&mut misread, &mut placed),
                        attributes,
                        value,
                        bands,
                        compression,
                    );
                }
                if !empty {
                    depth += 1;
                }
            }
            Event::End => {
                depth -= 1;
                if depth == 0 {
                    in_root = false;
                }
            }
            Event::Text(_) | Event::Other => {}
        }
    }
    Ok(Metadata {
        bands: out,
        repairs: repairs.notes,
        misread: misread.into_values().collect(),
        placed: placed.items.into_iter().flatten().collect(),
    })
}

/// Whether GDAL reads an `IMAGE_STRUCTURE` item of this key, in an image of
/// this compression, rather than skipping it (`LoadMetadata`).
fn image_structure_key(key: &str, compression: u16) -> bool {
    let is = |names: &[&str]| names.iter().any(|n| key.eq_ignore_ascii_case(n));
    is(&["OVERVIEW_RESAMPLING", "INTERLEAVE"])
        || (compression == 50001 && is(&["COMPRESSION_REVERSIBILITY", "WEBP_LEVEL"]))
        || (compression == 34887 && is(&["MAX_Z_ERROR", "MAX_Z_ERROR_OVERVIEW"]))
        || (matches!(compression, 50002 | 52546)
            && is(&[
                "COMPRESSION_REVERSIBILITY",
                "JXL_DISTANCE",
                "JXL_ALPHA_DISTANCE",
                "JXL_EFFORT",
            ]))
}

/// One `Item`, applied to the band it names, as GDAL applies it.
fn item(
    out: &mut BTreeMap<u16, BandMetadata>,
    (misread, placed): (&mut Misreads, &mut Placements),
    attributes: &[(String, String)],
    value: Option<&str>,
    bands: u16,
    compression: u16,
) {
    let get = |key: &str| {
        attributes
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    };
    let (Some(key), Some(value)) = (get("name"), value) else {
        return;
    };
    if get("domain").is_some_and(|d| d.eq_ignore_ascii_case("IMAGE_STRUCTURE"))
        && !image_structure_key(key, compression)
    {
        return;
    }
    let role = get("role").unwrap_or("");
    let is = |name: &str| role.eq_ignore_ascii_case(name);
    let what = if is("scale") {
        "a scale"
    } else if is("offset") {
        "an offset"
    } else if is("unittype") {
        "units"
    } else if is("description") {
        "a description"
    } else {
        return;
    };
    // `sample` absent, or -1, is the dataset, which no band reads.
    let Some(text) = get("sample") else {
        return;
    };
    let sample = atoi(text);
    let stated = states_integer(text, i128::from(sample), &['.']);
    let note = |placement| Placed {
        what,
        text: text.to_owned(),
        placement,
    };
    let band = match i32::try_from(sample) {
        Ok(-1) if stated => return,
        Ok(-1) => return placed.push(note(Placement::Dataset)),
        Ok(_) => match u16::try_from(sample) {
            Ok(band) if band < bands => band,
            // A band past the last, or below -1, is skipped, as GDAL skips
            // it.
            _ => {
                return placed.push(note(Placement::NoBand {
                    read: sample,
                    stated,
                }));
            }
        },
        // GDAL's `atoi` keeps the low 32 bits of `strtol`'s reading.
        #[allow(clippy::cast_possible_truncation)]
        Err(_) => {
            return placed.push(note(Placement::PastInt {
                wrapped: sample as i32,
            }));
        }
    };
    placed.replaced(band, what);
    if !stated {
        placed.push(note(Placement::Band(band)));
    }
    // GDAL unescapes the value a second time (see the module docs).
    let value = unescape(value);
    let meta = out.entry(band).or_default();
    if is("scale") || is("offset") {
        let offset = is("offset");
        let (used, why) = number_read(&value);
        if offset {
            meta.offset = Some(used);
        } else {
            meta.scale = Some(used);
        }
        // A later item wins, so only the last one's reading is said.
        match why {
            Some(why) => {
                let role = if offset { "offset" } else { "scale" };
                misread.insert(
                    (band, offset),
                    Misread {
                        band,
                        role,
                        text: value,
                        why,
                        used,
                    },
                );
            }
            None => {
                misread.remove(&(band, offset));
            }
        }
    } else if is("unittype") {
        meta.units = Some(value);
    } else {
        meta.description = Some(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::cpl_atof_m;

    fn band(meta: &Metadata, b: u16) -> &BandMetadata {
        meta.bands.get(&b).expect("band")
    }

    fn read_ok(text: &str, bands: u16) -> Metadata {
        read(text, bands, 1).expect("well-formed")
    }

    fn scale_of(text: &str) -> Option<f64> {
        let doc = format!(
            r#"<GDALMetadata><Item name="S" sample="0" role="scale">{text}</Item></GDALMetadata>"#
        );
        band(&read_ok(&doc, 1), 0).scale()
    }

    #[test]
    fn reads_what_gdal_writes() {
        let text = r#"<GDALMetadata>
  <Item name="OFFSET" sample="0" role="offset">273.15</Item>
  <Item name="SCALE" sample="0" role="scale">0.01</Item>
  <Item name="UNITTYPE" sample="0" role="unittype">K</Item>
  <Item name="DESCRIPTION" sample="1" role="description">rain &amp;amp; snow</Item>
  <Item name="AREA_OR_POINT">Area</Item>
</GDALMetadata>"#;
        let meta = read_ok(text, 2);
        assert_eq!(meta.bands.len(), 2);
        assert!(meta.repairs.is_empty());
        let b0 = band(&meta, 0);
        assert_eq!(
            (b0.scale(), b0.offset(), b0.units()),
            (Some(0.01), Some(273.15), Some("K"))
        );
        // Unescaped twice, as GDAL does.
        assert_eq!(band(&meta, 1).description(), Some("rain & snow"));
    }

    #[test]
    fn follows_gdals_rules_for_odd_items() {
        let text = r#"<?xml version="1.0"?><!-- c --><gdalmetadata>
  <ITEM NAME="S" SAMPLE="x" ROLE="Scale">2.5e1junk</ITEM>
  <Item name="S" sample="0" role="scale">3</Item>
  <Item name="O" sample="5" role="offset">9</Item>
  <Item name="O" sample="-2" role="offset">9</Item>
  <Item sample="0" role="offset">9</Item>
  <Item name="O" sample="0" role="offset"><b/>9</Item>
  <Item name="O" sample="0" role="offset"><!-- c -->9</Item>
  <Item name="O" sample="0" role="offset">9<?pi?></Item>
  <Item name="U" sample="0" role="unittype"></Item>
  <Item name="U" sample="1" role="unittype"><![CDATA[mm/day]]></Item>
  <Item name="D" sample="1" role="description">
    two words </Item>
  <Item name="X" sample="1" role="colorinterp">Gray</Item>
</gdalmetadata>"#;
        let meta = read_ok(text, 2);
        // `sample="x"` is band 0, and the later item for it wins.
        assert_eq!(band(&meta, 0).scale(), Some(3.0));
        // Past the bands, below -1, with no name, with an element, comment
        // or processing instruction beside the text: none is read, and an
        // empty item has no value.
        assert_eq!(band(&meta, 0).offset(), None);
        assert_eq!(band(&meta, 0).units(), None);
        assert_eq!(band(&meta, 1).units(), Some("mm/day"));
        // The text starts at its first character that is not white space.
        assert_eq!(band(&meta, 1).description(), Some("two words "));
        assert_eq!(meta.bands.len(), 2);
        assert!(meta.repairs.is_empty());
    }

    #[test]
    fn a_number_is_read_as_cpl_atof_m_reads_it() {
        for (text, want) in [
            ("2.5e1junk", 25.0),
            ("0,01", 0.01),
            (" 1,5e2", 150.0),
            ("1.5,2", 1.5),
            ("+3", 3.0),
            ("++3", 0.0),
            ("junk", 0.0),
            ("-Infinity", f64::NEG_INFINITY),
            ("1.#INF", f64::INFINITY),
            ("1e999", f64::INFINITY),
        ] {
            assert_eq!(scale_of(text), Some(want), "{text}");
        }
        for text in ["1.#QNAN", "-1.#IND", "1.#SNAN", "NaN"] {
            assert!(scale_of(text).unwrap().is_nan(), "{text}");
        }
    }

    /// The first `CPLAtofM` here, kept as a reference: it parsed every
    /// prefix of the span, longest first, until one was a number, which is
    /// right and quadratic. The one-pass scan must agree with it.
    fn by_prefixes(text: &str) -> f64 {
        let comma = text
            .bytes()
            .take(50)
            .find(|&b| matches!(b, b',' | b'.' | 0))
            .is_some_and(|b| b == b',');
        let text = text.trim_start_matches([' ', '\t', '\r', '\n']);
        let starts = |prefix: &str| text.starts_with(prefix);
        let starts_ci = |prefix: &str| {
            text.get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        };
        if starts("-1.#QNAN") || starts("-1.#IND") || starts("1.#QNAN") || starts("1.#SNAN") {
            return f64::NAN;
        }
        if starts_ci("-1.#INF") {
            return f64::NEG_INFINITY;
        }
        if starts_ci("1.#INF") {
            return f64::INFINITY;
        }
        let body = text.strip_prefix('+').unwrap_or(text);
        let point = if comma { b',' } else { b'.' };
        let len = body
            .bytes()
            .position(|b| {
                !(b.is_ascii_digit() || b == point || matches!(b, b'+' | b'-' | b'e' | b'E'))
            })
            .unwrap_or(body.len());
        // The span, with the decimal mark as a point, for Rust's parser; `+`
        // after the one skipped is no number, as `fast_float` reads it.
        let span: String = body[..len]
            .chars()
            .map(|c| if comma && c == ',' { '.' } else { c })
            .collect();
        let number = if span.starts_with('+') {
            None
        } else {
            span.char_indices()
                .map(|(at, c)| at + c.len_utf8())
                .rev()
                .find_map(|end| span[..end].parse::<f64>().ok())
        };
        if let Some(value) = number {
            return value;
        }
        let named = |name: &str| {
            body.get(..name.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(name))
        };
        if named("-infinity") || named("-inf") {
            f64::NEG_INFINITY
        } else if named("infinity") || named("inf") {
            f64::INFINITY
        } else if named("nan") {
            f64::NAN
        } else {
            0.0
        }
    }

    #[test]
    fn the_one_pass_number_agrees_with_parsing_every_prefix() {
        let same = |text: &str| {
            let (one, every) = (cpl_atof_m(text), by_prefixes(text));
            assert!(
                one.to_bits() == every.to_bits() || (one.is_nan() && every.is_nan()),
                "{text:?}: {one} against {every}"
            );
            one
        };
        // Review's cases (#1980), each with what C's grammar reads.
        for (text, want) in [
            ("++5", 0.0),
            ("+1.#INF", 1.0),
            ("1e", 1.0),
            ("1e+", 1.0),
            ("e5", 0.0),
            ("0x10", 0.0),
            ("\u{b}5", 0.0),
            ("\u{c}5", 0.0),
            ("1.", 1.0),
            (".5", 0.5),
            ("-.5e1", -5.0),
            ("1.e2", 100.0),
            (".", 0.0),
            ("-", 0.0),
            ("-.", 0.0),
            ("1..2", 1.0),
            ("1e5e5", 100_000.0),
            ("1-1", 1.0),
            ("--1", 0.0),
            ("-+1", 0.0),
            ("-1e-2x", -0.01),
            ("12,5,3", 12.5),
        ] {
            assert_eq!(same(text), want, "{text:?}");
        }
        for text in ["-nan", "nan(123)", "-nan(123)"] {
            same(text);
        }
        assert!(same("nan(123)").is_nan());
        // Every string of up to four of the bytes the grammar turns on.
        let alphabet = ["1", "0", ".", ",", "-", "+", "e", "E", "x", " ", "i", "n"];
        let mut texts = vec![String::new()];
        for _ in 0..4 {
            let longer: Vec<String> = texts
                .iter()
                .flat_map(|t| alphabet.iter().map(move |c| format!("{t}{c}")))
                .collect();
            for text in &longer {
                same(text);
            }
            texts = longer;
        }
    }

    #[test]
    fn an_image_structure_item_is_skipped_unless_gdal_reads_its_key() {
        let scale = |key: &str, domain: &str, compression: u16| {
            let doc = format!(
                r#"<GDALMetadata><Item name="{key}" sample="0" role="scale" domain="{domain}">2</Item></GDALMetadata>"#
            );
            read(&doc, 1, compression)
                .unwrap()
                .bands
                .get(&0)
                .and_then(BandMetadata::scale)
        };
        assert_eq!(scale("S", "IMAGE_STRUCTURE", 1), None);
        assert_eq!(scale("S", "image_structure", 1), None);
        assert_eq!(scale("INTERLEAVE", "IMAGE_STRUCTURE", 1), Some(2.0));
        assert_eq!(scale("WEBP_LEVEL", "IMAGE_STRUCTURE", 1), None);
        assert_eq!(scale("WEBP_LEVEL", "IMAGE_STRUCTURE", 50001), Some(2.0));
        assert_eq!(scale("MAX_Z_ERROR", "IMAGE_STRUCTURE", 34887), Some(2.0));
        assert_eq!(scale("JXL_EFFORT", "IMAGE_STRUCTURE", 52546), Some(2.0));
        // Any other domain is read as none is.
        assert_eq!(scale("S", "OTHER", 1), Some(2.0));
    }

    #[test]
    fn three_faults_gdal_reads_past_are_read_past_and_noted() {
        let cases = [
            (
                r#"<GDALMetadata><Item name="S" sample="0" role="scale">2</ITEM></gdalmetadata>"#,
                "another case",
            ),
            (
                r#"<GDALMetadata><Item name=S sample=0 role=scale>2</Item></GDALMetadata>"#,
                "no quotes",
            ),
            (
                r#"before<GDALMetadata><Item name="S" sample="0" role="scale">2</Item></GDALMetadata>after"#,
                "outside the root",
            ),
            (
                r#"<![CDATA[x]]><GDALMetadata><Item name="S" sample="0" role="scale">2</Item></GDALMetadata>"#,
                "outside the root",
            ),
        ];
        for (text, note) in cases {
            let meta = read_ok(text, 1);
            assert_eq!(band(&meta, 0).scale(), Some(2.0), "{text}");
            assert_eq!(meta.repairs.len(), 1, "{text}: {:?}", meta.repairs);
            assert!(meta.repairs[0].contains(note), "{text}: {:?}", meta.repairs);
        }
        // An unquoted value is a token: one character, then letters, digits
        // and `-_.:`, not unescaped.
        let meta = read_ok(
            r#"<GDALMetadata><Item name=S sample=+0 role=unittype>K</Item><Item name=D sample=0 role=description>&amp;</Item></GDALMetadata>"#,
            1,
        );
        assert_eq!(band(&meta, 0).units(), Some("K"));
        assert_eq!(band(&meta, 0).description(), Some("&"));
        // `domain=a`, then an attribute `&amp` with no value: refused.
        let text = r#"<GDALMetadata><Item name=S sample=0 domain=a&amp>K</Item></GDALMetadata>"#;
        assert!(read(text, 1, 1).is_err());
    }

    #[test]
    fn a_document_that_is_not_well_formed_is_refused_whole() {
        for text in [
            "<GDALMetadata><Item name=\"S\" sample=\"0\" role=\"scale\">2</GDALMetadata>",
            "<GDALMetadata>",
            "<GDALMetadata></Item>",
            "<GDALMetadata><Item>2</Meti></GDALMetadata>",
            "<GDALMetadata><Item name=>2</Item></GDALMetadata>",
            "<GDALMetadata><Item name=/>2</Item></GDALMetadata>",
            "<GDALMetadata><Item name\"S\">2</Item></GDALMetadata>",
            "<GDALMetadata><Item name=\"S>2</Item></GDALMetadata>",
            "<GDALMetadata><!-- open</GDALMetadata>",
            "< GDALMetadata/>",
        ] {
            assert!(read(text, 1, 1).is_err(), "{text}");
        }
    }

    #[test]
    fn only_the_first_root_of_that_name_is_read() {
        let text = r#"<GDALMetadata/><GDALMetadata><Item name="S" sample="0" role="scale">2</Item></GDALMetadata>"#;
        assert!(read_ok(text, 1).bands.is_empty());
        let nested = r#"<GDALMetadata><Group><Item name="S" sample="0" role="scale">2</Item></Group></GDALMetadata>"#;
        assert!(read_ok(nested, 1).bands.is_empty());
    }

    #[test]
    fn escapes_that_name_nothing_are_kept() {
        assert_eq!(
            unescape("a &b; &#x41; &#66; &#xD800; &"),
            "a &b; A B &#xD800; &"
        );
        // A `;` too far off ends no escape.
        assert_eq!(unescape("&#x0000000000041;"), "&#x0000000000041;");
    }

    #[test]
    fn a_sample_past_a_c_int_is_skipped() {
        let text = r#"<GDALMetadata><Item name="S" sample="4294967296" role="scale">2</Item></GDALMetadata>"#;
        assert!(read_ok(text, 1).bands.is_empty());
    }

    #[test]
    fn a_deep_document_costs_no_recursion() {
        let depth = 100_000;
        let text = format!("{}{}", "<a>".repeat(depth), "</a>".repeat(depth));
        assert!(read_ok(&text, 1).bands.is_empty());
    }
}
