//! Style names spelled out: some fonts name their styles in short forms, such as "R", "BdIt" or
//! "Md Cn It", where most write "Regular", "Bold Italic" or "Medium Condensed Italic".

use std::borrow::Cow;

/// The short forms of style words fonts use, each with its word. A prefix (Semi, Extra, Ultra, Demi)
/// joins the word after it, as in "SemiBold".
const SHORT: &[(&str, &str)] = &[
    ("R", "Regular"),
    ("Rg", "Regular"),
    ("Reg", "Regular"),
    ("B", "Bold"),
    ("Bd", "Bold"),
    ("Bld", "Bold"),
    ("I", "Italic"),
    ("It", "Italic"),
    ("Ita", "Italic"),
    ("Ital", "Italic"),
    ("L", "Light"),
    ("Lt", "Light"),
    ("M", "Medium"),
    ("Md", "Medium"),
    ("Med", "Medium"),
    ("T", "Thin"),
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
    ("Ex", "Extended"),
    ("Ext", "Extended"),
    ("Nr", "Narrow"),
    ("Wd", "Wide"),
    ("Ob", "Oblique"),
    ("Obl", "Oblique"),
    ("Sl", "Slanted"),
    ("Ds", "Display"),
    ("S", "Semi"),
    ("Sm", "Semi"),
    ("Smi", "Semi"),
    ("Dm", "Demi"),
    ("X", "Extra"),
    ("Xt", "Extra"),
    ("Ult", "Ultra"),
    ("U", "Ultra"),
];

/// The style words a short form may sit beside, as in "BoldIt"; each is already spelled out.
const WORDS: &[&str] = &[
    "Regular",
    "Bold",
    "Italic",
    "Light",
    "Medium",
    "Thin",
    "Black",
    "Book",
    "Heavy",
    "Condensed",
    "Compressed",
    "Extended",
    "Narrow",
    "Wide",
    "Oblique",
    "Slanted",
    "Display",
    "Semi",
    "Demi",
    "Extra",
    "Ultra",
    "Hairline",
];

/// The words that join the word after them.
const PREFIXES: &[&str] = &["Semi", "Demi", "Extra", "Ultra"];

/// `style` with its short forms spelled out: "R" is "Regular", "BdIt" "Bold Italic", "SBd"
/// "SemiBold". A word is spelled out only when each of its parts is a short form or a style word
/// and one of them is short, so a name such as "SemiBold", "Caption" or "W3" stays as it is.
pub fn spelled_out(style: &str) -> Cow<'_, str> {
    let words: Vec<&str> = style.split(' ').collect();
    let mut changed = false;
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    for word in words {
        match spell_word(word) {
            Some(parts) => {
                changed = true;
                out.extend(parts);
            }
            None => out.push(word.to_owned()),
        }
    }
    if !changed {
        return Cow::Borrowed(style);
    }
    // A prefix joins the word after it.
    let mut joined: Vec<String> = Vec::with_capacity(out.len());
    let mut pending: Option<String> = None;
    for word in out {
        let word = match pending.take() {
            Some(prefix) => prefix + &word,
            None => word,
        };
        if PREFIXES.contains(&word.as_str()) {
            pending = Some(word);
        } else {
            joined.push(word);
        }
    }
    joined.extend(pending);
    Cow::Owned(joined.join(" "))
}

/// The words of a short-form `word`, split before each capital: "BdIt" is Bold, Italic. None when
/// a part is no style word or none of them is short.
fn spell_word(word: &str) -> Option<Vec<String>> {
    if word.is_empty() || !word.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    let mut start = 0;
    for (at, c) in word.char_indices().skip(1) {
        if c.is_ascii_uppercase() {
            parts.push(&word[start..at]);
            start = at;
        }
    }
    parts.push(&word[start..]);
    let mut short = false;
    let mut spelled = Vec::with_capacity(parts.len());
    for part in parts {
        if let Some((_, full)) = SHORT.iter().find(|(abbr, _)| *abbr == part) {
            short = true;
            spelled.push((*full).to_owned());
        } else if WORDS.contains(&part) {
            spelled.push(part.to_owned());
        } else {
            return None;
        }
    }
    short.then_some(spelled)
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
