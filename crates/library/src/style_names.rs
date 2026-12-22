//! Style names spelled out: some fonts name their styles in short forms, such as "R", "BdIt" or
//! "Md Cn It", where most write "Regular", "Bold Italic" or "Medium Condensed Italic".
//!
//! A wrong name is worse than a short one, so a style is spelled out only when every word of it is
//! known and can mean one thing. "Ex" is Extra or Extended, and "L" is Light or a size: they are in
//! no list here, and a style with one keeps its own name.

use std::borrow::Cow;
use std::collections::HashMap;

use crate::face::fold;

/// What a style word tells of a face. A style has at most one word of each kind: in "Regular B"
/// the "B" is a variant's letter, no second weight.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Weight,
    Width,
    Slope,
    /// The use a style is drawn for.
    Use,
    /// It joins the weight or width after it, as in "SemiBold".
    Prefix,
}

/// The style words, each with its kind.
const WORDS: &[(&str, Kind)] = &[
    ("Hairline", Kind::Weight),
    ("Thin", Kind::Weight),
    ("Ultralight", Kind::Weight),
    ("Extralight", Kind::Weight),
    ("Light", Kind::Weight),
    ("Semilight", Kind::Weight),
    ("Book", Kind::Weight),
    ("Regular", Kind::Weight),
    ("Medium", Kind::Weight),
    ("Demibold", Kind::Weight),
    ("Semibold", Kind::Weight),
    ("Bold", Kind::Weight),
    ("Extrabold", Kind::Weight),
    ("Ultrabold", Kind::Weight),
    ("Black", Kind::Weight),
    ("Heavy", Kind::Weight),
    ("Condensed", Kind::Width),
    ("Compressed", Kind::Width),
    ("Extended", Kind::Width),
    ("Narrow", Kind::Width),
    ("Wide", Kind::Width),
    ("Italic", Kind::Slope),
    ("Oblique", Kind::Slope),
    ("Slanted", Kind::Slope),
    ("Display", Kind::Use),
    ("Semi", Kind::Prefix),
    ("Demi", Kind::Prefix),
    ("Extra", Kind::Prefix),
    ("Ultra", Kind::Prefix),
];

/// The short forms of style words, each with its word.
const SHORT: &[(&str, &str)] = &[
    ("Rg", "Regular"),
    ("Reg", "Regular"),
    ("Bd", "Bold"),
    ("Bld", "Bold"),
    ("It", "Italic"),
    ("Ita", "Italic"),
    ("Ital", "Italic"),
    ("Lt", "Light"),
    ("Md", "Medium"),
    ("Med", "Medium"),
    ("Th", "Thin"),
    ("Blk", "Black"),
    ("Bk", "Book"),
    ("Hv", "Heavy"),
    ("Hvy", "Heavy"),
    ("Cn", "Condensed"),
    ("Cd", "Condensed"),
    ("Cond", "Condensed"),
    ("Cm", "Compressed"),
    ("Comp", "Compressed"),
    ("Nr", "Narrow"),
    ("Wd", "Wide"),
    ("Ob", "Oblique"),
    ("Obl", "Oblique"),
    ("Sl", "Slanted"),
    ("Ds", "Display"),
    ("Sm", "Semi"),
    ("Smi", "Semi"),
    ("Dm", "Demi"),
    ("Xt", "Extra"),
    ("Ult", "Ultra"),
];

/// The words in capitals alone that mean one style. Any other is a size ("XL"), a numeral ("II"),
/// a foundry ("LT") or a use ("UI") as easily as a style.
const CAPITALS: &[(&str, &[&str])] = &[("R", &["Regular"]), ("B", &["Bold"]), ("I", &["Italic"]), ("BI", &["Bold", "Italic"])];

/// The prefixes of one letter, which count only in front of a longer part of the same word, as in
/// "SBd": alone they are sizes.
const LETTER_PREFIXES: &[(&str, &str)] = &[("S", "Semi"), ("X", "Extra"), ("U", "Ultra")];

/// The weights and widths a prefix stands in front of.
const PREFIXED: &[&str] = &["Thin", "Light", "Bold", "Black", "Heavy", "Condensed", "Compressed", "Extended", "Narrow", "Wide"];

/// `style` with its short forms spelled out: "R" is "Regular", "BdIt" "Bold Italic", "SBd"
/// "SemiBold". A style with a word that isn't known, or that can mean something else, stays whole
/// as it is, as does one with nothing short in it.
pub fn spelled_out(style: &str) -> Cow<'_, str> {
    spell(style).map_or(Cow::Borrowed(style), Cow::Owned)
}

/// The names the styles `styles` of one family show: each [spelled out](spelled_out), except those
/// that would then read alike though the font names them apart, which keep their own names.
pub fn spelled_out_in_family<'a>(styles: &[&'a str]) -> Vec<Cow<'a, str>> {
    let mut names: Vec<Cow<'a, str>> = styles.iter().map(|&style| spelled_out(style)).collect();
    if names.iter().all(|name| matches!(name, Cow::Borrowed(_))) {
        return names;
    }
    // Each name with the style that has it; none once two have.
    let mut taken: HashMap<String, Option<&str>> = HashMap::new();
    for (name, &style) in names.iter().zip(styles) {
        let holder = taken.entry(fold(name)).or_insert(Some(style));
        if *holder != Some(style) {
            *holder = None;
        }
    }
    for (name, &style) in names.iter_mut().zip(styles) {
        if taken.get(&fold(name)).is_some_and(Option::is_none) {
            *name = Cow::Borrowed(style);
        }
    }
    names
}

/// `style` spelled out; `None` when it has to stay as it is.
fn spell(style: &str) -> Option<String> {
    let mut short = false;
    let mut words: Vec<&str> = Vec::new();
    for word in style.split_whitespace() {
        if let Some((_, full)) = CAPITALS.iter().find(|(capitals, _)| *capitals == word) {
            short = true;
            words.extend(*full);
            continue;
        }
        let parts = parts(word);
        for (at, part) in parts.iter().copied().enumerate() {
            let full = |list: &[(&str, &'static str)]| list.iter().find(|(short, _)| *short == part).map(|(_, full)| *full);
            let before_longer = parts.get(at + 1).is_some_and(|next| next.len() > 1);
            if let Some(full) = full(SHORT).or_else(|| full(LETTER_PREFIXES).filter(|_| before_longer)) {
                short = true;
                words.push(full);
            } else {
                words.push(part);
            }
        }
    }
    if !short {
        return None;
    }
    let mut seen: Vec<Kind> = Vec::new();
    let mut out = String::with_capacity(style.len() * 2);
    let mut words = words.into_iter();
    while let Some(word) = words.next() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        let mut kind = kind_of(word)?;
        if kind == Kind::Prefix {
            let joined = words.next().filter(|next| PREFIXED.contains(next))?;
            out.push_str(joined);
            kind = kind_of(joined)?;
        }
        if seen.contains(&kind) {
            return None;
        }
        seen.push(kind);
    }
    Some(out)
}

fn kind_of(word: &str) -> Option<Kind> {
    WORDS.iter().find(|(known, _)| *known == word).map(|(_, kind)| *kind)
}

/// `word` split before each of its capitals: "BdIt" is "Bd", "It".
fn parts(word: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    for (at, _) in word.char_indices().skip(1).filter(|(_, c)| c.is_ascii_uppercase()) {
        parts.push(&word[start..at]);
        start = at;
    }
    parts.push(&word[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::spelled_out;

    #[test]
    fn short_style_names_are_spelled_out() {
        for (short, full) in [
            ("R", "Regular"),
            ("B", "Bold"),
            ("I", "Italic"),
            ("BI", "Bold Italic"),
            ("It", "Italic"),
            ("BdIt", "Bold Italic"),
            ("Blk", "Black"),
            ("Cn", "Condensed"),
            ("Md Cn It", "Medium Condensed Italic"),
            ("MdCnIt", "Medium Condensed Italic"),
            ("SBd", "SemiBold"),
            ("SemiBd", "SemiBold"),
            ("Semi Bd", "SemiBold"),
            ("SmBdIt", "SemiBold Italic"),
            ("Semibold It", "Semibold Italic"),
            ("XLt It", "ExtraLight Italic"),
            ("UltLt", "UltraLight"),
            ("BoldIt", "Bold Italic"),
            ("CondBd", "Condensed Bold"),
            ("BdCn", "Bold Condensed"),
            ("Condensed Bd", "Condensed Bold"),
            ("Bold I", "Bold Italic"),
        ] {
            assert_eq!(spelled_out(short), full, "{short}");
        }
    }

    #[test]
    fn a_style_name_with_a_word_that_isn_t_known_for_sure_stays_as_it_is() {
        for style in [
            // Spelled out, or no style words at all.
            "Regular",
            "Bold Italic",
            "SemiBold",
            "Semi Bold",
            "ExtraLight",
            "Caption",
            "W3",
            "Book Oblique",
            "Display",
            "45 Light",
            "Retina",
            "",
            // "Ex" and "Ext" are Extra or Extended.
            "ExBd",
            "ExtBd",
            "Ex",
            "BdEx",
            // Capitals that are sizes, foundries, numerals or more than one style.
            "IT",
            "BL",
            "LT",
            "UI",
            "II",
            "XL",
            "S",
            "M",
            "L",
            "X",
            "U",
            "T",
            "BOLD",
            "BOLD It",
            "Light LT",
            "UI Bold",
            "Style II",
            // An unknown word beside a known one.
            "Set B",
            "Style I",
            "Retina It",
            "Bd 2",
            "Bd-It",
            // A prefix with nothing it can stand before.
            "UltIt",
            "SIt",
            "Sm",
            "Ult",
            "Semi It",
            "Bd Semi",
            "SmRg",
            "S Bd",
            // Two weights, widths or slopes: one of them isn't the word it looks like.
            "Regular B",
            "Bold B",
            "Light Bd",
            "Condensed Nr",
            "Italic Obl",
        ] {
            assert_eq!(spelled_out(style), style, "{style}");
        }
    }
}
