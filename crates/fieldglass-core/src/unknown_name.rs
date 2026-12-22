//! A name a fixed vocabulary does not hold, and the one it probably meant
//! (#1075).
//!
//! Every option a host sends as a string (a projection, a scale, a
//! resampling method, a combine operation) is a choice from a short list. A
//! name outside the list is refused rather than read as the default, and the
//! refusal names the nearest entry when the name is close enough to be a slip:
//! `"lg10"` is answered with `"log10"`, `"Bilinear"` with `"bilinear"`.
//!
//! Dependency free, and in `core` because the vocabularies are: `ScaleMode`
//! and `Resampling` are parsed here, and the umbrella's own enums word their
//! refusals the same way through this type.

use crate::error::quoted;

/// A name that is not one of the `expected` ones.
///
/// [`Display`](std::fmt::Display) words the refusal for a person: the name as
/// given, the nearest expected one when there is a near one, and the whole
/// list. A program reads [`suggestion`](Self::suggestion) and
/// [`expected`](Self::expected) instead of parsing that text.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UnknownName {
    what: &'static str,
    given: String,
    expected: Vec<&'static str>,
    suggestion: Option<&'static str>,
}

impl UnknownName {
    /// `given` refused as a `what` (`"projection"`, `"scale mode"`), whose
    /// accepted names are `expected`.
    #[must_use]
    pub fn new(what: &'static str, given: &str, expected: &[&'static str]) -> Self {
        Self {
            what,
            given: given.to_string(),
            expected: expected.to_vec(),
            suggestion: nearest(given, expected),
        }
    }

    /// What kind of name was asked for, such as `"projection"`.
    #[must_use]
    pub fn what(&self) -> &'static str {
        self.what
    }

    /// The name as it was given.
    #[must_use]
    pub fn given(&self) -> &str {
        &self.given
    }

    /// Every name that is accepted, in the vocabulary's own order.
    #[must_use]
    pub fn expected(&self) -> &[&'static str] {
        &self.expected
    }

    /// The accepted name `given` is nearest to, when exactly one is near
    /// enough to be a slip of the keyboard; `None` otherwise.
    ///
    /// Near means equal once case, `_`, `-` and spaces are set aside, or
    /// within one edit (an insertion, deletion, substitution or swap of two
    /// neighbors) for every three characters of the shorter of the two, at
    /// least one: `"lg10"` finds `"log10"`, and `"max"` does not find
    /// `"mean"`. When one of the two starts the other and is three letters or
    /// more, the name is cut off or run on, and as far from the accepted one
    /// as the letters between: `"log"` finds `"log10"`, `"orth"` finds
    /// `"orthographic"` and `"scaleMode"` finds `"scale"`. The distance is
    /// taken to the whole name and to each of its
    /// `_`-separated words of three letters or more, so `"mercator"` finds
    /// `"web_mercator"`, and a whole name beats a word of another name that
    /// is as near: `"South"` finds `"south"`, not `"south_pole"`. Two names
    /// equally near suggest neither.
    #[must_use]
    pub fn suggestion(&self) -> Option<&'static str> {
        self.suggestion
    }
}

impl std::fmt::Display for UnknownName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "unknown {} {}",
            self.what,
            quoted(&shortened(&self.given))
        )?;
        if let Some(s) = self.suggestion {
            write!(f, "; did you mean {}?", quoted(s))?;
        }
        f.write_str(" (expected ")?;
        let n = self.expected.len();
        for (i, name) in self.expected.iter().enumerate() {
            let separator = match i {
                0 => "",
                _ if i + 1 == n && n == 2 => " or ",
                _ if i + 1 == n => ", or ",
                _ => ", ",
            };
            write!(f, "{separator}{}", quoted(name))?;
        }
        f.write_str(")")
    }
}

impl std::error::Error for UnknownName {}

/// The most characters of a refused name [`Display`](std::fmt::Display)
/// repeats. A longer one is cut there and ends in `…`, so a megabyte sent as
/// a name is not a megabyte of message.
const SHOWN_CHARS: usize = 64;

/// `given` as the refusal shows it: whole, or its first [`SHOWN_CHARS`]
/// characters and `…`.
fn shortened(given: &str) -> std::borrow::Cow<'_, str> {
    match given.char_indices().nth(SHOWN_CHARS) {
        None => std::borrow::Cow::Borrowed(given),
        Some((cut, _)) => std::borrow::Cow::Owned(format!("{}…", &given[..cut])),
    }
}

/// `name` folded for comparison: lowercase, without `_`, `-` or spaces.
fn folded(name: &str) -> Vec<char> {
    name.chars()
        .filter(|c| !matches!(c, '_' | '-' | ' '))
        .flat_map(char::to_lowercase)
        .collect()
}

/// The one entry of `expected` nearest `given`, by the rule
/// [`UnknownName::suggestion`] states, or `None` when none is near or two
/// are equally near.
///
/// For a list that is not a fixed vocabulary, such as a variable's own
/// dimension names (#1075), where [`UnknownName`] takes only `'static` ones.
#[must_use]
pub fn nearest<'a>(given: &str, expected: &[&'a str]) -> Option<&'a str> {
    let given = folded(given);
    if given.is_empty() {
        return None;
    }
    // Ranked by distance, and at one distance a whole name before a word of
    // one: the key is `(distance, is_word)`.
    let mut best: Option<((usize, bool), &'a str)> = None;
    let mut tied = false;
    for &name in expected {
        let whole = std::iter::once((folded(name), false));
        let words = name
            .split('_')
            .filter(|w| w.chars().count() >= 3)
            .map(|w| (folded(w), true));
        let Some(key) = whole
            .chain(words)
            .filter_map(|(candidate, is_word)| {
                // One that starts the other, three letters or more, is the
                // name cut off or run on: its distance is the letters between,
                // whatever the allowance.
                let (short, long) = if given.len() <= candidate.len() {
                    (&given, &candidate)
                } else {
                    (&candidate, &given)
                };
                if short.len() >= 3 && long.starts_with(short) {
                    return Some((long.len() - short.len(), is_word));
                }
                let limit = (given.len().min(candidate.len()) / 3).max(1);
                distance_within(&given, &candidate, limit).map(|d| (d, is_word))
            })
            .min()
        else {
            continue;
        };
        match best {
            Some((b, _)) if key > b => {}
            Some((b, _)) if key == b => tied = true,
            _ => {
                best = Some((key, name));
                tied = false;
            }
        }
    }
    best.filter(|_| !tied).map(|(_, name)| name)
}

/// The optimal-string-alignment distance between `a` and `b` (insertions,
/// deletions, substitutions, and swaps of two neighbors), or `None` when it
/// is past `limit`.
///
/// The length difference is a floor on the distance, so a pair that differs
/// in length by more than `limit` is answered without the table: a long
/// string a caller sends costs nothing beyond folding it.
fn distance_within(a: &[char], b: &[char], limit: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > limit {
        return None;
    }
    // Three rows of the table: two back, one back, and this one.
    let mut two_back: Vec<usize> = vec![0; b.len() + 1];
    let mut one_back: Vec<usize> = (0..=b.len()).collect();
    let mut row: Vec<usize> = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        row[0] = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut d = (one_back[j] + 1)
                .min(row[j - 1] + 1)
                .min(one_back[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(two_back[j - 2] + 1);
            }
            row[j] = d;
        }
        std::mem::swap(&mut two_back, &mut one_back);
        std::mem::swap(&mut one_back, &mut row);
    }
    let d = one_back[b.len()];
    (d <= limit).then_some(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROJECTIONS: &[&str] = &[
        "source",
        "equirectangular",
        "web_mercator",
        "orthographic",
        "polar_stereographic",
        "mollweide",
        "robinson",
        "equal_earth",
    ];

    fn suggest(given: &str, expected: &[&'static str]) -> Option<&'static str> {
        UnknownName::new("name", given, expected).suggestion()
    }

    #[test]
    fn a_slip_is_answered_with_the_name_it_missed() {
        assert_eq!(suggest("lg10", &["linear", "log10"]), Some("log10"));
        assert_eq!(suggest("linaer", &["linear", "log10"]), Some("linear"));
        assert_eq!(
            suggest("bilinera", &["nearest", "bilinear"]),
            Some("bilinear")
        );
        assert_eq!(
            suggest("neerest", &["nearest", "bilinear"]),
            Some("nearest")
        );
        assert_eq!(suggest("molweide", PROJECTIONS), Some("mollweide"));
        assert_eq!(
            suggest("equirectangualr", PROJECTIONS),
            Some("equirectangular")
        );
    }

    #[test]
    fn case_and_separators_are_set_aside() {
        assert_eq!(suggest("Log10", &["linear", "log10"]), Some("log10"));
        assert_eq!(suggest("LOG10", &["linear", "log10"]), Some("log10"));
        assert_eq!(
            suggest("p-o-l-a-r", PROJECTIONS),
            Some("polar_stereographic")
        );
        assert_eq!(suggest("web-mercator", PROJECTIONS), Some("web_mercator"));
        assert_eq!(suggest("WebMercator", PROJECTIONS), Some("web_mercator"));
        assert_eq!(suggest("equal earth", PROJECTIONS), Some("equal_earth"));
    }

    #[test]
    fn a_word_of_a_name_finds_the_name() {
        assert_eq!(suggest("mercator", PROJECTIONS), Some("web_mercator"));
        assert_eq!(suggest("mercartor", PROJECTIONS), Some("web_mercator"));
        assert_eq!(suggest("polar", PROJECTIONS), Some("polar_stereographic"));
        // A word under three letters is not a name of its own.
        assert_eq!(suggest("up", &["north_up", "south_up"]), None);
        assert_eq!(suggest("up", &["north_up", "flipped"]), None);
    }

    #[test]
    fn a_name_far_from_every_entry_suggests_nothing() {
        assert_eq!(suggest("product", &["a_minus_b", "mean", "ratio"]), None);
        assert_eq!(suggest("lambert", PROJECTIONS), None);
        assert_eq!(suggest("", PROJECTIONS), None);
        // Nothing given is near nothing, even a one-letter name.
        assert_eq!(suggest("", &["x", "linear"]), None);
        assert_eq!(suggest("___", PROJECTIONS), None);
        // One edit for every three letters of the shorter of the two: one
        // for a four-letter name, so two is too many.
        assert_eq!(suggest("lgo", &["linear", "log10"]), None);
        assert_eq!(suggest("lgo1", &["linear", "log10"]), None);
        assert_eq!(suggest("log2", &["linear", "log10"]), None);
        assert_eq!(suggest("ln", &["linear", "log10"]), None);
    }

    #[test]
    fn a_short_name_gets_the_allowance_of_its_own_length() {
        // Two edits from "mean", and three letters allow one.
        assert_eq!(suggest("max", &["a_minus_b", "mean", "ratio"]), None);
        // Two edits from the word "earth" of "equal_earth"; a start of
        // "orthographic" instead.
        assert_eq!(suggest("orth", PROJECTIONS), Some("orthographic"));
        assert_eq!(suggest("eart", PROJECTIONS), Some("equal_earth"));
    }

    #[test]
    fn a_short_or_cut_off_name_finds_the_longer_one() {
        assert_eq!(suggest("log", &["linear", "log10"]), Some("log10"));
        assert_eq!(suggest("robin", PROJECTIONS), Some("robinson"));
        assert_eq!(suggest("ortho", PROJECTIONS), Some("orthographic"));
        assert_eq!(suggest("Ortho", PROJECTIONS), Some("orthographic"));
        // Two letters are not a start.
        assert_eq!(suggest("lo", &["linear", "log10"]), None);
        // A name run on past an accepted one finds it.
        assert_eq!(suggest("scaleMode", &["min", "scale"]), Some("scale"));
        assert_eq!(suggest("lo10", &["lo", "x"]), None);
        // The nearer of two names it starts.
        assert_eq!(suggest("sout", PRESETS), Some("south"));
        assert_eq!(suggest("nort", PRESETS), Some("north"));
    }

    /// Every preset name, the two families together, as a host that does not
    /// know the target yet would list them.
    const PRESETS: &[&str] = &[
        "atlantic",
        "indian",
        "pacific",
        "americas",
        "north_pole",
        "south_pole",
        "north",
        "south",
    ];

    #[test]
    fn a_whole_name_beats_a_word_of_another_as_near() {
        // "south" is a whole name and a word of "south_pole": the whole name
        // wins, in any case.
        assert_eq!(suggest("South", PRESETS), Some("south"));
        assert_eq!(suggest("NORTH", PRESETS), Some("north"));
        assert_eq!(suggest("souht", PRESETS), Some("south"));
        assert_eq!(suggest("North_Pole", PRESETS), Some("north_pole"));
        // A word of one name and nothing else still finds it.
        assert_eq!(
            suggest("pole", &["north_pole", "linear"]),
            Some("north_pole")
        );
    }

    #[test]
    fn a_long_name_is_cut_in_the_refusal() {
        let long = "é".repeat(100);
        let e = UnknownName::new("projection", &long, &["source"]);
        let shown = e.to_string();
        assert!(
            shown.starts_with(&format!("unknown projection \"{}…\" (", "é".repeat(64))),
            "{shown}"
        );
        assert_eq!(e.given(), long, "the getter keeps the whole name");
        let exact = "x".repeat(64);
        assert!(
            UnknownName::new("projection", &exact, &["source"])
                .to_string()
                .contains(&format!("\"{exact}\" (")),
            "64 characters are shown whole"
        );
    }

    #[test]
    fn two_names_equally_near_suggest_neither() {
        // "pole" is a word of both.
        assert_eq!(suggest("pole", &["north_pole", "south_pole"]), None);
        assert_eq!(suggest("ab", &["ac", "ad"]), None);
        // A nearer name wins over one further away, whichever comes first.
        assert_eq!(suggest("ac", &["xx", "ab", "ac"]), Some("ac"));
        assert_eq!(suggest("abc", &["abd", "abc"]), Some("abc"));
    }

    #[test]
    fn the_distance_counts_each_kind_of_edit_once() {
        let d = |a: &str, b: &str| {
            let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
            distance_within(&a, &b, 10)
        };
        assert_eq!(d("abc", "abc"), Some(0));
        assert_eq!(d("abc", "abxc"), Some(1));
        assert_eq!(d("abc", "ac"), Some(1));
        assert_eq!(d("abc", "abx"), Some(1));
        assert_eq!(d("abc", "acb"), Some(1));
        assert_eq!(d("", "abc"), Some(3));
        assert_eq!(d("kitten", "sitting"), Some(3));
        // The limit is a ceiling, both by the table and by the length floor.
        let (a, b): (Vec<char>, Vec<char>) =
            ("kitten".chars().collect(), "sitting".chars().collect());
        assert_eq!(distance_within(&a, &b, 2), None);
        let long: Vec<char> = "x".repeat(1000).chars().collect();
        assert_eq!(distance_within(&long, &b, 2), None);
    }

    #[test]
    fn the_refusal_names_the_slip_and_the_list() {
        let e = UnknownName::new("scale mode", "lg10", &["linear", "log10"]);
        assert_eq!(
            e.to_string(),
            "unknown scale mode \"lg10\"; did you mean \"log10\"? (expected \"linear\" or \"log10\")"
        );
        let e = UnknownName::new(
            "projection",
            "lambert",
            &["source", "mollweide", "robinson"],
        );
        assert_eq!(
            e.to_string(),
            "unknown projection \"lambert\" (expected \"source\", \"mollweide\", or \"robinson\")"
        );
        let e = UnknownName::new("orientation", "x", &["north_up"]);
        assert_eq!(
            e.to_string(),
            "unknown orientation \"x\" (expected \"north_up\")"
        );
        assert_eq!(e.what(), "orientation");
        assert_eq!(e.given(), "x");
        assert_eq!(e.expected(), ["north_up"]);
    }

    /// A name a megabyte long is answered without the distance table, at the
    /// cost of folding it. The table of a name this long against one of a dozen
    /// letters is tens of millions of cells, which costs scores of times the
    /// fold, so the answer is held to four times the fold (and at least 1 ms,
    /// so a fold too quick to measure does not make the ceiling noise). The two
    /// are timed alternately, five runs each, the least of each, so a burst of
    /// load falls on both and a slow or instrumented runner moves both.
    #[test]
    fn a_long_name_costs_no_table() {
        let long = "y".repeat(1 << 20);
        assert_eq!(suggest(&long, PROJECTIONS), None);
        let (mut fold, mut suggestion) = (std::time::Duration::MAX, std::time::Duration::MAX);
        for _ in 0..5 {
            let start = std::time::Instant::now();
            std::hint::black_box(folded(&long));
            fold = fold.min(start.elapsed());
            let start = std::time::Instant::now();
            std::hint::black_box(suggest(&long, PROJECTIONS));
            suggestion = suggestion.min(start.elapsed());
        }
        let ceiling = fold.max(std::time::Duration::from_millis(1)) * 4;
        println!(
            "margin long name: {:.2}",
            ceiling.as_secs_f64() / suggestion.as_secs_f64()
        );
        assert!(
            suggestion <= ceiling,
            "suggesting for a long name took {suggestion:?}, over the {ceiling:?} that four \
             times the {fold:?} to fold it allows"
        );
    }
}
