//! Style names spelled out: some fonts name their styles in short forms, such as "R", "BdIt" or
//! "Md Cn It", where most write "Regular", "Bold Italic" or "Medium Condensed Italic".
//!
//! A wrong name is worse than a short one, so a style is spelled out only when the whole of its
//! name is one weight, with at most one width beside it and at most one slope after it, or a slope
//! alone, each in a form listed here. A form that means more than one thing in the names of real
//! fonts is in no list, and a style with one keeps its own name:
//!
//! - "Ex" is Extra or Extended, "L" Light or a size, "Bk" Book or Black, "Sl" Slanted or Slab;
//! - "Demi" and "Ultra" are weights of their own too, so "Demi Cond" is no width;
//! - "Sm" is Semi in "SmBd" and Small elsewhere;
//! - a name of capitals alone is a style only where the face is of that style ([`Named`]), and only
//!   in a family whose every such name is one: "I" is a numeral and "B" a variant as easily.

use std::borrow::Cow;
use std::collections::HashMap;

use crate::face::fold;

/// A face's style name, with what the font says of the face itself.
#[derive(Clone, Copy, Debug)]
pub struct Named<'a> {
    /// The style's name in the font.
    pub style: &'a str,
    /// 1 to 1000; 400 is regular.
    pub weight: f32,
    /// Italic or oblique.
    pub italic: bool,
}

/// What a style word tells of a face.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Weight,
    Width,
    Slope,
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
];

/// The short forms of style words, each with its word.
const SHORT: &[(&str, &str)] = &[
    ("Th", "Thin"),
    ("Lt", "Light"),
    ("Rg", "Regular"),
    ("Reg", "Regular"),
    ("Md", "Medium"),
    ("Med", "Medium"),
    ("Bd", "Bold"),
    ("Bld", "Bold"),
    ("Blk", "Black"),
    ("Hv", "Heavy"),
    ("Hvy", "Heavy"),
    ("Cn", "Condensed"),
    ("Cd", "Condensed"),
    ("Cond", "Condensed"),
    ("Cm", "Compressed"),
    ("Comp", "Compressed"),
    ("Nr", "Narrow"),
    ("Wd", "Wide"),
    ("It", "Italic"),
    ("Ita", "Italic"),
    ("Ital", "Italic"),
    ("Ob", "Oblique"),
    ("Obl", "Oblique"),
];

/// A word that joins the weight or width after it, as in "SemiBold".
struct Prefix {
    form: &'static str,
    word: &'static str,
    /// It stands before a width too.
    before_width: bool,
}

const fn prefix(form: &'static str, word: &'static str, before_width: bool) -> Prefix {
    Prefix { form, word, before_width }
}

/// The prefixes and their short forms. A short form counts only inside a word: alone it is a size.
const PREFIXES: &[Prefix] = &[
    prefix("Semi", "Semi", true),
    prefix("Extra", "Extra", true),
    prefix("Demi", "Demi", false),
    prefix("Ultra", "Ultra", false),
    prefix("X", "Extra", true),
    prefix("Xt", "Extra", true),
    prefix("S", "Semi", false),
    prefix("Sm", "Semi", false),
    prefix("Smi", "Semi", false),
    prefix("Dm", "Demi", false),
    prefix("U", "Ultra", false),
    prefix("Ult", "Ultra", false),
];

/// The weights a prefix stands before.
const PREFIXED: &[&str] = &["Thin", "Light", "Bold", "Black", "Heavy"];

/// The least weight of a face named "B"; "R" and "I" are lighter.
const BOLD: f32 = 600.0;

/// The style of `face` with its short forms spelled out: "R" is "Regular", "BdIt" "Bold Italic",
/// "SBd" "SemiBold". A name that isn't sure to mean one style stays as it is, as does one with
/// nothing short in it.
pub fn spelled_out(face: Named<'_>) -> Cow<'_, str> {
    if let Some(name) = lettered(face) {
        return Cow::Borrowed(name);
    }
    spell(face.style).map_or(Cow::Borrowed(face.style), Cow::Owned)
}

/// The names the styles of `faces`, the faces of one family, show: each
/// [spelled out](spelled_out), except those that would then read alike though the font names them
/// apart, which keep their own names. Names of capitals alone are spelled out together or not at
/// all, so faces with one name in the font show one name.
pub fn spelled_out_in_family<'a>(faces: &[Named<'a>]) -> Vec<Cow<'a, str>> {
    let capitals = |style: &str| !style.is_empty() && style.chars().all(char::is_uppercase);
    let letters = faces.iter().all(|&face| !capitals(face.style) || lettered(face).is_some());
    let shown = |&face: &Named<'a>| if letters || !capitals(face.style) { spelled_out(face) } else { Cow::Borrowed(face.style) };
    let mut names: Vec<Cow<'a, str>> = faces.iter().map(shown).collect();
    if names.iter().zip(faces).all(|(name, face)| *name == face.style) {
        return names;
    }
    // Each name with the style that has it; none once two have.
    let mut taken: HashMap<String, Option<&str>> = HashMap::new();
    for (name, face) in names.iter().zip(faces) {
        let holder = taken.entry(fold(name)).or_insert(Some(face.style));
        if *holder != Some(face.style) {
            *holder = None;
        }
    }
    for (name, face) in names.iter_mut().zip(faces) {
        if taken.get(&fold(name)).is_some_and(Option::is_none) {
            *name = Cow::Borrowed(face.style);
        }
    }
    names
}

/// The style a name of capitals alone stands for: one of the four a font's regular, bold, italic
/// and bold italic files are linked by, and only where `face` is that style.
fn lettered(face: Named<'_>) -> Option<&'static str> {
    match (face.style, face.weight >= BOLD, face.italic) {
        ("R", false, false) => Some("Regular"),
        ("B", true, false) => Some("Bold"),
        ("I", false, true) => Some("Italic"),
        ("BI", true, true) => Some("Bold Italic"),
        _ => None,
    }
}

/// `style` spelled out; `None` when it has to stay as it is.
fn spell(style: &str) -> Option<String> {
    // The parts of the name, each with whether it starts a word of it.
    let split = |word| parts(word).into_iter().enumerate().map(|(at, part)| (part, at == 0));
    let mut parts = style.split_whitespace().flat_map(split);
    let mut kinds: Vec<Kind> = Vec::new();
    let mut out = String::with_capacity(style.len() * 2);
    let mut short = false;
    while let Some((part, _)) = parts.next() {
        if !out.is_empty() {
            out.push(' ');
        }
        let (word, kind) = if let Some(prefix) = PREFIXES.iter().find(|prefix| prefix.form == part) {
            let (next, apart) = parts.next()?;
            let (word, kind) = word_of(next)?;
            let shortened = prefix.form != prefix.word;
            let joins = match kind {
                Kind::Weight => PREFIXED.contains(&word),
                Kind::Width => prefix.before_width,
                Kind::Slope => false,
            };
            if !joins || (shortened && apart) {
                return None;
            }
            short |= shortened || word != next;
            out.push_str(prefix.word);
            // Two words in the font's name stay two.
            if apart {
                out.push(' ');
            }
            (word, kind)
        } else {
            let (word, kind) = word_of(part)?;
            short |= word != part;
            (word, kind)
        };
        out.push_str(word);
        kinds.push(kind);
    }
    let whole = matches!(
        kinds.as_slice(),
        [Kind::Weight]
            | [Kind::Weight, Kind::Slope]
            | [Kind::Width, Kind::Weight]
            | [Kind::Width, Kind::Weight, Kind::Slope]
            | [Kind::Weight, Kind::Width]
            | [Kind::Weight, Kind::Width, Kind::Slope]
            // The regular weight goes unnamed.
            | [Kind::Slope]
    );
    (short && whole).then_some(out)
}

/// The style word `part` is or is short for, and its kind.
fn word_of(part: &str) -> Option<(&'static str, Kind)> {
    let part = SHORT.iter().find(|(short, _)| *short == part).map_or(part, |(_, word)| *word);
    WORDS.iter().find(|(word, _)| *word == part).copied()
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
    use super::{Named, spelled_out, spelled_out_in_family};

    /// The weight and slope of faces of every kind the short names of one letter tell apart.
    const FACES: [(f32, bool); 6] = [(300.0, false), (300.0, true), (400.0, false), (400.0, true), (700.0, false), (700.0, true)];

    #[test]
    fn a_style_is_spelled_out_only_when_its_whole_name_is_sure_to_mean_one_style() {
        let spelled = [
            ("Bd", "Bold"),
            ("Rg", "Regular"),
            ("Hv", "Heavy"),
            ("Blk", "Black"),
            ("BdIt", "Bold Italic"),
            ("BoldIt", "Bold Italic"),
            ("BdOb", "Bold Oblique"),
            ("ThIt", "Thin Italic"),
            ("HvIt", "Heavy Italic"),
            ("BdCn", "Bold Condensed"),
            ("BdCnIt", "Bold Condensed Italic"),
            ("MdCnIt", "Medium Condensed Italic"),
            ("Md Cn It", "Medium Condensed Italic"),
            ("MdCnObl", "Medium Condensed Oblique"),
            ("BlkCnObl", "Black Condensed Oblique"),
            ("Med Cond", "Medium Condensed"),
            ("LtCm", "Light Compressed"),
            ("Nr Bd", "Narrow Bold"),
            ("CondBd", "Condensed Bold"),
            ("Condensed Bd", "Condensed Bold"),
            ("SmBd", "SemiBold"),
            ("SmBdIt", "SemiBold Italic"),
            ("SBd", "SemiBold"),
            ("SBdIt", "SemiBold Italic"),
            ("SemiBd", "SemiBold"),
            ("DmBd", "DemiBold"),
            ("UltBd", "UltraBold"),
            ("UltLt", "UltraLight"),
            ("XBdCn", "ExtraBold Condensed"),
            ("XLtIt", "ExtraLight Italic"),
            ("XLt It", "ExtraLight Italic"),
            ("BdXCn", "Bold ExtraCondensed"),
            ("Semibold It", "Semibold Italic"),
            // Words apart in the font's name stay apart.
            ("Semi Bd", "Semi Bold"),
            ("Semi Bold It", "Semi Bold Italic"),
            ("Extra Light It", "Extra Light Italic"),
            ("It", "Italic"),
            ("Ital", "Italic"),
            ("Obl", "Oblique"),
        ];
        let kept = [
            // Demi and Ultra are weights before a width, and prefixes only before a weight.
            "Demi Cond",
            "Demi Cn",
            "DemiCn",
            "DmCn",
            "DmCnObl",
            "Ultra Cond",
            "UltCn",
            "UltNr",
            "Demi",
            "Demi It",
            "Ultra",
            // One letter beside other words.
            "Medium I",
            "Medium II",
            "Light I",
            "Bold I",
            "Style I",
            "Style II",
            "Regular B",
            "Bold B",
            "Condensed B",
            "Wide B",
            "Display B",
            "Italic B",
            "Set B",
            "S Bd",
            // Capitals that are sizes, foundries, numerals or more than one style.
            "A",
            "II",
            "III",
            "IT",
            "BL",
            "LT",
            "UI",
            "XL",
            "DB",
            "EB",
            "S",
            "M",
            "L",
            "X",
            "U",
            "T",
            "W3",
            "BOLD",
            "BOLD It",
            "Light LT",
            "UI Bold",
            // Forms that mean more than one thing.
            "Bk",
            "BkIt",
            "Sm Cn",
            "SmCn",
            "Sm Bd",
            "Sl Bd",
            "Ex",
            "ExBd",
            "ExtBd",
            "BdEx",
            "LtEx",
            // Words that are no weight, width or slope.
            "LtDs",
            "Text It",
            "Caption It",
            "Retina It",
            "55 Rg",
            "Bd 2",
            "Bd-It",
            "Fett It",
            "Gras Ital",
            // A prefix with nothing it can stand before.
            "UltIt",
            "SIt",
            "Sm",
            "Ult",
            "Semi It",
            "Bd Semi",
            "SmRg",
            // Two of a kind, a slope before its weight, or a width without a weight.
            "Light Bd",
            "Bd Cn Nr",
            "Condensed Nr",
            "Italic Obl",
            "It Bd",
            "Cn",
            "Cn It",
            // Nothing short.
            "",
            "Regular",
            "Bold Italic",
            "SemiBold",
            "Semi Bold",
            "ExtraLight",
            "Caption",
            "Display",
            "Book Oblique",
            "45 Light",
            "55 Roman",
            "Retina",
            "Kursiv",
            "Halbfett",
            "Demi-gras",
            "Italique",
            "太字",
            "標準",
            "粗体",
            "常规",
            "レギュラー",
        ];
        for (weight, italic) in FACES {
            for (style, full) in spelled {
                assert_eq!(spelled_out(Named { style, weight, italic }), full, "{style}");
            }
            for style in kept {
                assert_eq!(spelled_out(Named { style, weight, italic }), style, "{style} at {weight}, italic {italic}");
            }
        }
    }

    #[test]
    fn a_name_of_capitals_alone_is_the_style_only_of_a_face_that_has_it() {
        for (weight, italic) in FACES {
            for (style, full, has_it) in [
                ("R", "Regular", weight < 600.0 && !italic),
                ("B", "Bold", weight >= 600.0 && !italic),
                ("I", "Italic", weight < 600.0 && italic),
                ("BI", "Bold Italic", weight >= 600.0 && italic),
            ] {
                let shown = if has_it { full } else { style };
                assert_eq!(spelled_out(Named { style, weight, italic }), shown, "{style} at {weight}, italic {italic}");
            }
        }
    }

    /// A family's names of capitals alone are its styles only where each of them is one.
    #[test]
    fn letters_are_spelled_out_only_in_a_family_where_each_is_one_style() {
        let up = |style, weight| Named { style, weight, italic: false };
        let it = |style, weight| Named { style, weight, italic: true };
        for (faces, shown) in [
            (vec![up("B", 400.0), up("B", 700.0)], vec!["B", "B"]),
            (vec![up("R", 400.0), it("R", 400.0)], vec!["R", "R"]),
            (vec![it("I", 400.0), it("II", 400.0), it("III", 400.0)], vec!["I", "II", "III"]),
            (vec![up("A", 700.0), up("B", 700.0)], vec!["A", "B"]),
            (vec![up("R", 400.0), it("I", 400.0), up("B", 700.0), it("BI", 700.0)], vec!["Regular", "Italic", "Bold", "Bold Italic"]),
            (vec![up("R", 400.0), it("BdIt", 700.0)], vec!["Regular", "Bold Italic"]),
            (vec![up("R", 400.0), up("Regular", 400.0)], vec!["R", "Regular"]),
            // Two versions of one style are one style; a capital that is none keeps the others' letters.
            (vec![up("B", 700.0), up("B", 700.0), up("Lt", 300.0)], vec!["Bold", "Bold", "Light"]),
            (vec![up("L", 300.0), up("R", 400.0), up("M", 500.0), up("B", 700.0)], vec!["L", "R", "M", "B"]),
        ] {
            assert_eq!(spelled_out_in_family(&faces), shown, "{faces:?}");
        }
    }
}
