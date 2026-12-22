//! The search box's language, which `docs/search.md` explains to users.
//!
//! A search is words a space apart. A plain word has to match; a word that starts with `-` must
//! not match; of the words that start with `+`, one has to match. A word can be a quoted phrase
//! (`"open sans"`), a whole family name (`=arial`) or a filter (`name:value`), and each of those
//! takes `-` and `+` too. A `-` or `+` inside a word is part of it, as in "Bebas-Neue", and so is
//! a quote that isn't at the start of a word or a value, as in `12"`. Characters that only steer a
//! text's direction or its line breaks, which come along with pasted text, are no part of a search.
//!
//! `has:` asks for characters, so quotes are characters too in its value, except a pair of straight
//! ones around others. It asks for what a reader sees: a letter and its marks are the one character
//! that holds them, where there is one, and characters that show nothing count only on their own.
//!
//! Filters read the same values as smart-filter rules, so most become [`Rule`]s that the query
//! engine runs the way it runs a smart filter's. Filter names are English, as the rule names in
//! the settings file are.

use chrono::{DateTime, Datelike, Months, NaiveDate};
use craft::i18n::Folder;
use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::{canonical_combining_class, compose};

use super::{ACTIVATION, FORMATS, Property};
use crate::face::Origins;
use crate::marks::{Field, Op, Rule};
use crate::traits::{Category, script_code_of};

/// A parsed search.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Search {
    /// Each has to match.
    pub all: Vec<Term>,
    /// One has to match, when there are any.
    pub any: Vec<Term>,
    /// None may match.
    pub none: Vec<Term>,
}

impl Search {
    /// Whether it keeps every family.
    pub fn is_empty(&self) -> bool {
        self.all.is_empty() && self.any.is_empty() && self.none.is_empty()
    }

    /// The categories its words without a sign and those with `+` ask for.
    pub fn categories(&self) -> impl Iterator<Item = Category> {
        let rules = self.all.iter().chain(&self.any).filter_map(|term| if let Term::Rules(rules) = term { Some(rules) } else { None });
        rules.flatten().filter(|rule| rule.field == Field::Category && rule.op == Op::Is).filter_map(|rule| Category::from_id(&rule.value))
    }

    /// The plain words that have to match, which the names of collections, tags, smart filters
    /// and folders are matched against.
    pub fn words(&self) -> Vec<String> {
        self.all.iter().filter_map(|term| if let Term::Text(word) = term { Some(word.clone()) } else { None }).collect()
    }
}

/// Where a place filter looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Places {
    /// Folders, collections and tags.
    Any,
    /// The library's folders and the folders inside them.
    Folders,
    /// Collections.
    Collections,
    /// Tags.
    Tags,
}

/// One part of a search, which a family matches or not.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Term {
    /// Folded text inside the family's names, styles, designers or foundries, or inside the name
    /// of one of its tags, automatic tags or its category.
    Text(String),
    /// Folded text inside one of its style names.
    Style(String),
    /// Folded text inside the name of a folder, collection or tag that holds it.
    Place(Places, String),
    /// Smart-filter rules, all of which it matches.
    Rules(Vec<Rule>),
    /// A [`Property`] it has.
    Property(Property),
    /// Copies from there.
    Origin(Origins),
    /// It needs attention, as [`super::View::NeedsAttention`] shows.
    Attention,
    /// One of its styles is known to have a glyph for each of these characters.
    Has(Vec<char>),
    /// A filter with a value it doesn't know: no family matches it, and among the `+` and `-`
    /// terms it doesn't count.
    Unknown,
}

/// Why part of a search doesn't do what it looks like.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchProblem {
    /// `name:` isn't a filter; the word is searched as plain text.
    UnknownFilter(String),
    /// The filter doesn't know the value.
    UnknownValue {
        /// The filter's name.
        filter: String,
        /// The value it doesn't know.
        value: String,
        /// The word starts with `-` or `+` and is ignored; without one it matches no family.
        ignored: bool,
    },
}

/// What a word asks of a family.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sign {
    Must,
    Any,
    Not,
}

/// `query` parsed, its text folded with `folder`, and what in it can't be used.
pub(super) fn parse(folder: &Folder, query: &str) -> (Search, Vec<SearchProblem>) {
    let mut search = Search::default();
    let mut problems = Vec::new();
    for token in tokens(query) {
        if token == "-" || token == "+" {
            // A sign still waiting for its word.
            continue;
        }
        let (sign, rest) = signed(&token);
        let term = if let Some(name) = rest.strip_prefix('=') {
            let name = unquote(name);
            (!folder.key(name).is_empty()).then(|| Term::Rules(vec![rule(Field::Name, Op::Is, name)]))
        } else if let Some((name, value)) = filter_parts(rest) {
            let value = value_of(&name, value);
            // An accent or a mark alone leaves nothing to look for, except in a font's characters.
            let blank = value.trim().is_empty() || (name != HAS && folder.key(value).is_empty());
            match filter(folder, &name, value) {
                Err(Unknown::Filter) => {
                    let word = format!("{name}:{value}");
                    problems.push(SearchProblem::UnknownFilter(name));
                    text(folder, &word)
                }
                // A filter still being typed (`is:`) asks for nothing yet.
                _ if blank => None,
                Ok(term) => Some(term),
                Err(Unknown::Value) => {
                    problems.push(SearchProblem::UnknownValue { filter: name, value: value.to_owned(), ignored: sign != Sign::Must });
                    Some(Term::Unknown)
                }
            }
        } else {
            text(folder, rest)
        };
        if let Some(term) = term {
            let terms = match sign {
                Sign::Must => &mut search.all,
                Sign::Any => &mut search.any,
                Sign::Not => &mut search.none,
            };
            if !terms.contains(&term) {
                terms.push(term);
            }
        }
    }
    (search, problems)
}

/// Whether `query` uses this language: a `-` or `+` in front of a word, a whole name after `=`, a
/// quoted phrase or a filter this version knows. A search that looks for plain names alone reads
/// such a query as part of a name.
pub(super) fn uses_language(folder: &Folder, query: &str) -> bool {
    tokens(query).iter().any(|token| {
        let (sign, rest) = signed(token);
        sign != Sign::Must
            || rest.starts_with('=')
            || rest.starts_with(opens_quote)
            || filter_parts(rest).is_some_and(|(name, value)| !matches!(filter(folder, &name, value_of(&name, value)), Err(Unknown::Filter)))
    })
}

/// `search` as a smart filter's rules and whether all of them have to match; `None` when a
/// smart filter can't hold it: `+` words beside other words, or a term no rule can say (a
/// style, a place by part of its name, where copies come from, needing attention, characters, or
/// a value its filter doesn't know). A plain word becomes a rule on the name alone, so the filter
/// doesn't look at styles, tags, designers and foundries as the search does.
pub(super) fn as_filter(search: &Search) -> Option<(bool, Vec<Rule>)> {
    if search.any.is_empty() {
        let kept = search.all.iter().map(|term| rules_of(term, false));
        let left_out = search.none.iter().map(|term| rules_of(term, true));
        let rules: Vec<Rule> = kept.chain(left_out).collect::<Option<Vec<_>>>()?.into_iter().flatten().collect();
        return (!rules.is_empty()).then_some((true, rules));
    }
    if !search.all.is_empty() || !search.none.is_empty() {
        return None;
    }
    // One rule each, so that "any of them" means any of the terms.
    let rules = search.any.iter().map(|term| rules_of(term, false).filter(|rules| rules.len() == 1)).collect::<Option<Vec<_>>>()?;
    Some((false, rules.into_iter().flatten().collect()))
}

/// The rules `term` is, all of which match, or with `negate` none of which: only a single rule
/// can be turned round.
fn rules_of(term: &Term, negate: bool) -> Option<Vec<Rule>> {
    let rules = match term {
        Term::Text(word) => vec![rule(Field::Name, Op::Contains, word)],
        Term::Rules(rules) => rules.clone(),
        Term::Property(Property::Variable) => vec![rule(Field::Variable, Op::Is, "")],
        _ => return None,
    };
    if !negate {
        return Some(rules);
    }
    let [only] = rules.as_slice() else { return None };
    let op = match only.op {
        Op::Is => Op::IsNot,
        Op::IsNot => Op::Is,
        Op::Contains => Op::NotContains,
        Op::NotContains => Op::Contains,
        Op::Before | Op::After | Op::Other(_) => return None,
    };
    Some(vec![Rule { op, ..only.clone() }])
}

/// The sign `token` starts with, and the word after it. A sign with nothing after it is a word.
fn signed(token: &str) -> (Sign, &str) {
    match token.split_at_checked(1) {
        Some(("-", rest)) if !rest.is_empty() => (Sign::Not, rest),
        Some(("+", rest)) if !rest.is_empty() => (Sign::Any, rest),
        _ => (Sign::Must, token),
    }
}

/// The words of `query`: runs of non-space characters, a quoted phrase's spaces kept.
fn tokens(query: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    // The test for the end of the phrase the character is in.
    let mut phrase: Option<fn(char) -> bool> = None;
    for (at, c) in query.char_indices().filter(|(_, c)| !steers(*c)) {
        if let Some(ends) = phrase {
            if ends(c) {
                phrase = None;
            }
            current.push(c);
        } else if c.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        } else {
            // A joiner joins two letters, so one before a word or its value is no part of it.
            if joins(c) && takes_phrase(&current) && !asks_for_characters(&current) {
                continue;
            }
            if opens_quote(c) && takes_phrase(&current) {
                let rest = query.get(at + c.len_utf8()..).unwrap_or_default();
                phrase = if !asks_for_characters(&current) {
                    Some(closes_quote)
                } else if c == '"' && holds_characters(rest) {
                    Some(|c| c == '"')
                } else {
                    None
                };
            }
            current.push(c);
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Whether a quote after `before`, the start of a word, opens a phrase: at the start of the word
/// or of its value. Anywhere else it is part of the word, as the inch mark of `12"` is.
fn takes_phrase(before: &str) -> bool {
    let before = before.strip_prefix(['-', '+']).unwrap_or(before);
    before.is_empty() || before == "=" || filter_parts(before).is_some_and(|(_, value)| value.is_empty())
}

/// Whether `before`, a word up to its value, is the `has:` filter.
fn asks_for_characters(before: &str) -> bool {
    filter_parts(before.strip_prefix(['-', '+']).unwrap_or(before)).is_some_and(|(name, _)| name == HAS)
}

/// Whether the straight quote before `rest` is the first of a pair that holds characters: the next
/// one has some before it, and ends the word.
fn holds_characters(rest: &str) -> bool {
    let rest: String = rest.chars().filter(|c| !steers(*c)).collect();
    rest.split_once('"').is_some_and(|(held, after)| !held.trim().is_empty() && after.chars().next().is_none_or(char::is_whitespace))
}

/// Zero-width non-joiner and joiner.
fn joins(c: char) -> bool {
    matches!(c, '\u{200C}' | '\u{200D}')
}

/// Whether `c` shows nothing itself and only picks how the characters beside it look: joiners,
/// variation selectors, tags and the grapheme joiner.
fn shows_nothing(c: char) -> bool {
    joins(c) || matches!(c, '\u{34F}' | '\u{180B}'..='\u{180F}' | '\u{FE00}'..='\u{FE0F}' | '\u{E0020}'..='\u{E007F}' | '\u{E0100}'..='\u{E01EF}')
}

/// The characters of `text`, each letter and the marks after it as one character where there is one.
/// A character without marks stays as it is, though normalization would make a letter of the ohm sign.
fn composed(text: &str) -> Vec<char> {
    let mut whole: Vec<char> = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(first) = chars.next() {
        let mut letter = vec![first];
        while let Some(mark) = chars.next_if(|c| canonical_combining_class(*c) != 0) {
            letter.push(mark);
        }
        if letter.len() > 1 {
            letter = letter.into_iter().nfc().collect();
        }
        for c in letter {
            // The letters of a Korean syllable and some Indic vowel signs compose without being marks.
            if let Some(last) = whole.last_mut()
                && let Some(one) = compose(*last, c)
            {
                *last = one;
            } else {
                whole.push(c);
            }
        }
    }
    whole
}

/// Whether `c` shows nothing and only steers the text around it: soft hyphen, zero-width space,
/// direction marks, embeddings and isolates, word joiner and byte order mark. The joiners shape
/// letters in Persian and Indic text and stay inside a word.
fn steers(c: char) -> bool {
    matches!(c, '\u{AD}' | '\u{61C}' | '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

/// Straight quotes, and the marks that open or close a phrase in English, German and Swedish.
fn opens_quote(c: char) -> bool {
    c == '\u{201e}' || closes_quote(c)
}

fn closes_quote(c: char) -> bool {
    matches!(c, '"' | '\u{201c}' | '\u{201d}')
}

/// `text` without the quotes around it; a phrase still being typed has only the first.
fn unquote(text: &str) -> &str {
    text.strip_prefix(opens_quote).map_or(text, |phrase| phrase.strip_suffix(closes_quote).unwrap_or(phrase).trim())
}

/// The value of filter `name`, written `value`, without the quotes that hold it together. Those of
/// `has:` are characters to look for, unless a pair of straight ones holds others.
fn value_of<'a>(name: &str, value: &'a str) -> &'a str {
    if name != HAS {
        return unquote(value);
    }
    let held = value.strip_prefix('"').and_then(|held| held.strip_suffix('"')).filter(|held| !held.trim().is_empty());
    held.unwrap_or(value)
}

/// A plain word, folded; `None` when nothing is left of it.
fn text(folder: &Folder, word: &str) -> Option<Term> {
    let word = folder.key(unquote(word));
    (!word.is_empty()).then_some(Term::Text(word))
}

/// The lower-case name and the value of a filter word, `name:value`; `None` for a word that
/// isn't one, such as `10:30` or a quoted phrase with a colon in it.
fn filter_parts(word: &str) -> Option<(String, &str)> {
    let (name, value) = word.split_once(':')?;
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_alphabetic())).then(|| (name.to_ascii_lowercase(), value))
}

fn rule(field: Field, op: Op, value: &str) -> Rule {
    Rule { field, op, value: value.to_owned() }
}

/// The filter by the characters a font draws.
const HAS: &str = "has";

/// What of a filter word isn't known.
enum Unknown {
    Filter,
    Value,
}

/// The term of filter `name` with `value`.
fn filter(folder: &Folder, name: &str, value: &str) -> Result<Term, Unknown> {
    let place = |places| Term::Place(places, folder.key(value));
    Ok(match name {
        "name" => Term::Rules(vec![rule(Field::Name, Op::Contains, value)]),
        "style" => Term::Style(folder.key(value)),
        "by" | "designer" => Term::Rules(vec![rule(Field::Designer, Op::Contains, value)]),
        "foundry" => Term::Rules(vec![rule(Field::Foundry, Op::Contains, value)]),
        "in" => place(Places::Any),
        "folder" => place(Places::Folders),
        "collection" => place(Places::Collections),
        "tag" => place(Places::Tags),
        "is" => is(value).ok_or(Unknown::Value)?,
        "format" => {
            let known = FORMATS.iter().any(|(format, _)| format.eq_ignore_ascii_case(value));
            if !known {
                return Err(Unknown::Value);
            }
            Term::Rules(vec![rule(Field::Format, Op::Is, value)])
        }
        "script" => Term::Rules(vec![rule(Field::Script, Op::Is, script_code_of(value).ok_or(Unknown::Value)?)]),
        "category" => Term::Rules(vec![rule(Field::Category, Op::Is, category(value).ok_or(Unknown::Value)?.id())]),
        "styles" => Term::Rules(vec![styles(value).ok_or(Unknown::Value)?]),
        "added" => Term::Rules(added(value).ok_or(Unknown::Value)?),
        HAS => {
            let mut chars = composed(value);
            chars.retain(|c| !c.is_whitespace());
            if !chars.iter().all(|c| shows_nothing(*c)) {
                chars.retain(|c| !shows_nothing(*c));
            }
            chars.sort_unstable();
            chars.dedup();
            Term::Has(chars)
        }
        _ => return Err(Unknown::Filter),
    })
}

/// The term of `is:value`.
fn is(value: &str) -> Option<Term> {
    let value = value.to_ascii_lowercase();
    Some(match value.as_str() {
        "variable" => Term::Property(Property::Variable),
        "italic" | "italics" => Term::Property(Property::Italics),
        "mono" | "monospaced" => Term::Property(Property::Monospaced),
        "favourite" | "favorite" => Term::Rules(vec![rule(Field::Favourite, Op::Is, "")]),
        "system" => Term::Origin(Origins::SYSTEM),
        "store" => Term::Origin(Origins::STORE),
        "problem" | "attention" => Term::Attention,
        _ => {
            let (name, _) = ACTIVATION.iter().find(|(name, _)| *name == value.as_str())?;
            Term::Rules(vec![rule(Field::Activation, Op::Is, name)])
        }
    })
}

/// The category `value` names: its id, or a common other name for it.
fn category(value: &str) -> Option<Category> {
    let value = value.to_ascii_lowercase();
    let id = match value.as_str() {
        "sans-serif" | "sansserif" => "sans",
        "monospace" | "monospaced" => "mono",
        "handwriting" | "handwritten" => "script",
        "symbol" | "icons" | "icon" => "symbols",
        "math" => "maths",
        other => other,
    };
    Category::from_id(id)
}

/// The rule of `styles:value`: a number, or a number after `>`, `>=`, `<` or `<=`. Every family has
/// a style, so more than 0 is all of them, as 0 or more is.
fn styles(value: &str) -> Option<Rule> {
    let number = |text: &str| text.trim().parse::<u32>().ok();
    let (op, wanted) = if let Some(n) = value.strip_prefix(">=") {
        (Op::After, number(n)?.saturating_sub(1))
    } else if let Some(n) = value.strip_prefix("<=") {
        (Op::Before, number(n)?.saturating_add(1))
    } else if let Some(n) = value.strip_prefix('>') {
        (Op::After, number(n)?)
    } else if let Some(n) = value.strip_prefix('<') {
        (Op::Before, number(n)?)
    } else {
        (Op::Is, number(value)?)
    };
    Some(rule(Field::Styles, op, &wanted.to_string()))
}

/// The rules of `added:value`: a span back from today (`7d`, `2w`, `3m`, `1y`), a day (`2026-12-05`),
/// a month (`2026-12`) or a year (`2026`), and a day after `>` or `<`. The library counts days from
/// 1970 on, so an earlier day stands for the first one.
fn added(value: &str) -> Option<Vec<Rule>> {
    let first_day = DateTime::UNIX_EPOCH.date_naive();
    let after = |day: NaiveDate| rule(Field::Added, Op::After, &day.max(first_day).to_string());
    let before = |day: NaiveDate| rule(Field::Added, Op::Before, &day.max(first_day).to_string());
    if let Some(day) = value.strip_prefix('>') {
        return Some(vec![after(date(day)?)]);
    }
    if let Some(day) = value.strip_prefix('<') {
        return Some(vec![before(date(day)?)]);
    }
    if let Some(days) = span_days(value) {
        // "In the last 7 days": today and the six days before it.
        return Some(vec![rule(Field::Added, Op::After, &days.to_string())]);
    }
    let parts: Vec<&str> = value.split('-').collect();
    let number = |text: &str| text.parse::<u32>().ok();
    let (first, next) = match parts.as_slice() {
        [year] if year.len() == 4 => {
            let first = NaiveDate::from_ymd_opt(i32::try_from(number(year)?).ok()?, 1, 1)?;
            (first, first.with_year(first.year() + 1)?)
        }
        [year, month] => {
            let first = NaiveDate::from_ymd_opt(i32::try_from(number(year)?).ok()?, number(month)?, 1)?;
            (first, first.checked_add_months(Months::new(1))?)
        }
        [_, _, _] => {
            let day = date(value)?;
            (day, day.succ_opt()?)
        }
        _ => return None,
    };
    Some(vec![after(first.pred_opt()?), before(next)])
}

fn date(text: &str) -> Option<NaiveDate> {
    text.trim().parse().ok()
}

/// The days of a span such as `7d`, `2w`, `3m` (30 days each) or `1y`. A bare number is no
/// span: `2026` is a year.
fn span_days(value: &str) -> Option<u32> {
    let value = value.to_ascii_lowercase();
    let at = value.find(|c: char| !c.is_ascii_digit())?;
    let (number, unit) = value.split_at(at);
    let n: u32 = number.parse().ok()?;
    let per = match unit {
        "d" => 1,
        "w" => 7,
        "m" => 30,
        "y" => 365,
        _ => return None,
    };
    n.checked_mul(per)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(query: &str) -> (Search, Vec<SearchProblem>) {
        parse(&Folder::new("en"), query)
    }

    #[test]
    fn signs_sort_words_into_must_any_and_none_and_a_hyphen_inside_a_word_stays_in_it() {
        let (search, problems) = parsed("260526 +arial +lato -bold bebas-neue");
        assert!(problems.is_empty());
        assert_eq!(search.all.len(), 2, "the plain words must match: {search:?}");
        assert_eq!(search.any.len(), 2, "the + words are one group: {search:?}");
        assert_eq!(search.none.len(), 1, "the - word is left out: {search:?}");
        assert!(search.all.iter().any(|t| matches!(t, Term::Text(w) if w.contains('-'))), "a hyphen inside a word stays: {search:?}");
        assert!(parsed("- +").0.is_empty(), "a lone sign asks for nothing");
    }

    #[test]
    fn a_quoted_phrase_is_one_word_with_its_space() {
        let (search, _) = parsed("-\"open sans\" serif");
        assert_eq!(search.none.len(), 1);
        assert!(matches!(&search.none[0], Term::Text(w) if w.contains(' ')), "{search:?}");
        assert_eq!(search.all.len(), 1);
    }

    #[test]
    fn an_unknown_filter_is_searched_as_text_and_reported_and_an_unknown_value_matches_nothing() {
        let (search, problems) = parsed("iz:active is:sparkly 10:30");
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(matches!(&problems[0], SearchProblem::UnknownFilter(name) if name == "iz"));
        assert!(matches!(&problems[1], SearchProblem::UnknownValue { filter, .. } if filter == "is"));
        assert!(matches!(&search.all[0], Term::Text(_)), "the unknown filter's word is text: {search:?}");
        assert_eq!(search.all[1], Term::Unknown);
        assert!(matches!(&search.all[2], Term::Text(_)), "a time is no filter");
        assert!(parsed("is:").0.is_empty() && parsed("is:").1.is_empty(), "a filter being typed asks for nothing yet");
    }

    #[test]
    fn a_filter_name_that_isn_t_known_is_text_with_or_without_a_value() {
        for (query, words) in [("Foo: Bar", &["foo:", "bar"][..]), ("iz:", &["iz:"]), ("foo:\"a b\"", &["foo:a b"])] {
            let (search, problems) = parsed(query);
            assert_eq!(search.words(), words, "{query}");
            assert_eq!(problems.len(), 1, "{query} is reported: {problems:?}");
        }
        for typing in ["is:", "styles:", "-in:", "name:\""] {
            let (search, problems) = parsed(typing);
            assert!(search.is_empty() && problems.is_empty(), "{typing} asks for nothing yet: {search:?} {problems:?}");
        }
    }

    #[test]
    fn a_quote_opens_a_phrase_only_at_the_start_of_a_word_or_a_value() {
        let (search, _) = parsed("12\" -arial");
        assert_eq!(search.words(), ["12\""], "an inch mark is part of its word");
        assert_eq!(search.none, [Term::Text("arial".into())], "and leaves the next word its minus");
        for phrase in ["\"open sans\"", "“open sans”", "„open sans“", "”open sans”", "„open sans\""] {
            let (search, _) = parsed(&format!("{phrase} -bold"));
            assert_eq!(search.words(), ["open sans"], "{phrase}");
            assert_eq!(search.none.len(), 1, "{phrase} ends at its closing quote");
        }
        assert_eq!(parsed("-„open sans“ serif").0.none, [Term::Text("open sans".into())]);
        assert_eq!(parsed("style:„bold italic“ -x").0.all, [Term::Style("bold italic".into())]);
        assert_eq!(parsed("\"open sans").0.words(), ["open sans"], "a phrase still being typed");
    }

    #[test]
    fn has_asks_for_quote_characters_and_a_pair_of_straight_quotes_round_others_is_a_phrase() {
        for (query, chars) in [
            ("has:“”", &['“', '”'][..]),
            ("has:„“", &['“', '„']),
            ("has:“", &['“']),
            ("has:\"", &['"']),
            ("has:\"\"", &['"']),
            ("has:\"€ ß\"", &['ß', '€']),
            ("has:\"“ ”\"", &['“', '”']),
            ("has:€\"", &['"', '€']),
        ] {
            assert_eq!(parsed(query).0.all, [Term::Has(chars.to_vec())], "{query}");
        }
        for query in ["has:“ -arial", "has:\" -arial"] {
            assert_eq!(parsed(query).0.none, [Term::Text("arial".into())], "{query}: the next word keeps its minus");
        }
        assert!(parsed("has:").0.is_empty());
    }

    #[test]
    fn a_quote_asked_for_leaves_the_words_after_it_whole() {
        let quote = Term::Has(vec!['"']);
        let phrase = Term::Text("open sans".into());
        for (query, all) in [
            ("has:\" \"open sans\"", vec![quote.clone(), phrase.clone()]),
            ("has:\"\" \"open sans\"", vec![quote.clone(), phrase.clone()]),
            ("has:\" style:\"open sans\"", vec![quote, Term::Style("open sans".into())]),
            ("has:\"ß €\" \"open sans\"", vec![Term::Has(vec!['ß', '€']), phrase.clone()]),
            // A mark that steers the text after the closing quote is no part of the search.
            ("has:\"ß €\"\u{200E} \"open sans\"", vec![Term::Has(vec!['ß', '€']), phrase]),
        ] {
            assert_eq!(parsed(query).0.all, all, "{query}");
        }
    }

    #[test]
    fn has_asks_only_for_what_a_reader_sees() {
        for (query, chars) in [
            // Selectors, joiners and tags beside a character, as emoji pickers write them.
            ("has:\u{2764}\u{FE0F}", &['\u{2764}'][..]),
            ("has:👨\u{200D}👩", &['👨', '👩']),
            ("has:1\u{FE0F}\u{20E3}", &['1', '\u{20E3}']),
            ("has:🏴\u{E0067}\u{E0062}\u{E007F}", &['🏴']),
            ("has:葛\u{E0100}", &['葛']),
            // On their own they are what is asked for.
            ("has:\u{FE0F}", &['\u{FE0F}']),
            ("has:\u{200D}", &['\u{200D}']),
            // Letters written as a base and its marks, in any order, and as jamo.
            ("has:e\u{301}", &['é']),
            ("has:e\u{302}\u{301}", &['ế']),
            ("has:ê\u{323}", &['ệ']),
            ("has:\u{1112}\u{1161}\u{11AB}", &['한']),
            // No single character holds these, and a mark can stand alone.
            ("has:x\u{301}", &['x', '\u{301}']),
            ("has:\u{5E9}\u{5C1}", &['\u{5C1}', '\u{5E9}']),
            ("has:\u{301}", &['\u{301}']),
            // The ohm sign and a compatibility ideograph aren't the letters that look like them.
            ("has:\u{2126}", &['\u{2126}']),
            ("has:\u{F900}", &['\u{F900}']),
        ] {
            assert_eq!(parsed(query).0.all, [Term::Has(chars.to_vec())], "{}", query.escape_unicode());
        }
    }

    #[test]
    fn a_joiner_before_a_word_or_its_value_is_no_part_of_it() {
        for joiner in ['\u{200C}', '\u{200D}'] {
            for (query, starts) in [
                ("-arial", &[0, 1][..]),
                ("+arial", &[0, 1]),
                ("=arial", &[0, 1]),
                ("bold -arial", &[0, 5, 6]),
                ("\"open sans\"", &[0]),
                ("-is:variable", &[0, 1, 4]),
                ("has:€", &[0, 4]),
            ] {
                for &at in starts {
                    let pasted = format!("{}{joiner}{}", &query[..at], &query[at..]);
                    assert_eq!(parsed(&pasted), parsed(query), "{query} with {joiner:?} at {at}");
                }
            }
        }
    }

    #[test]
    fn invisible_marks_are_no_part_of_a_search() {
        // Right-to-left and left-to-right marks, an isolate and its end, and a byte order mark.
        for mark in ['\u{200F}', '\u{200E}', '\u{2067}', '\u{2069}', '\u{FEFF}'] {
            for query in ["-arial", "+arial", "=arial", "\"open sans\"", "is:variable", "-has:€", "style:bold", "bebas-neue"] {
                for (at, _) in query.char_indices() {
                    let pasted = format!("{}{mark}{}", &query[..at], &query[at..]);
                    assert_eq!(parsed(&pasted), parsed(query), "{query} with {mark:?} at {at}");
                }
            }
            for name in ["style", "-name", "by", "in", "has", "is"] {
                assert_eq!(parsed(&format!("{name}:{mark}")), parsed(""), "{name}: is still being typed");
            }
        }
        // An accent alone is no text either, but a character a font can have.
        assert!(parsed("style:\u{301}").0.is_empty());
        assert_eq!(parsed("has:\u{301}").0.all, [Term::Has(vec!['\u{301}'])]);
    }

    #[test]
    fn a_word_typed_twice_is_asked_for_once() {
        let (search, _) = parsed("sans Sans has:ab has:ba -x -x +y +y");
        assert_eq!((search.all.len(), search.any.len(), search.none.len()), (2, 1, 1), "{search:?}");
    }

    #[test]
    fn filter_values_are_read_by_their_names_codes_and_aliases() {
        for query in ["script:arabic", "script:Arab", "category:sans-serif", "format:WOFF2", "is:mono", "is:partly-active", "styles:>=4", "has:€ß"]
        {
            let (search, problems) = parsed(query);
            assert!(problems.is_empty(), "{query}: {problems:?}");
            assert_eq!(search.all.len(), 1, "{query}");
        }
        assert!(!parsed("script:klingon").1.is_empty());
        assert!(!parsed("styles:many").1.is_empty());
    }

    #[test]
    fn added_reads_spans_days_months_and_years_as_ranges() {
        let span = |query: &str| match &parsed(query).0.all[0] {
            Term::Rules(rules) => rules.clone(),
            other => panic!("{query}: {other:?}"),
        };
        assert_eq!(span("added:2w")[0].value, "14");
        let month = span("added:2026-12");
        assert_eq!(month.len(), 2, "a month is a range");
        assert!(month[0].value < month[1].value, "it starts before it ends: {month:?}");
        assert!(month[0].value.as_str() < "2026-12-01" && month[1].value.as_str() > "2026-12-31", "{month:?}");
        let year = span("added:2026");
        assert!(year[0].value.as_str() < "2026-01-01" && year[1].value.as_str() > "2026-12-31", "{year:?}");
        assert!(parsed("added:soon").1.len() == 1);
    }

    #[test]
    fn numbers_and_days_at_the_ends_of_their_range_are_values_a_rule_can_hold() {
        let rules = |query: &str| match parsed(query) {
            (search, problems) if problems.is_empty() => match search.all.as_slice() {
                [Term::Rules(rules)] => rules.clone(),
                other => panic!("{query}: {other:?}"),
            },
            (_, problems) => panic!("{query}: {problems:?}"),
        };
        // Every family has a style, so more than none is every family.
        assert_eq!(rules("styles:>=0"), [rule(Field::Styles, Op::After, "0")]);
        assert_eq!(rules("styles:<=4294967295"), [rule(Field::Styles, Op::Before, "4294967295")]);
        // The library counts days from 1970 on, and nothing was added before.
        for query in ["added:>1960-01-01", "added:<1960-01-01", "added:1960", "added:1960-02", "added:1960-02-03", "added:1970"] {
            assert!(rules(query).iter().all(|rule| rule.value.as_str() >= "1970-01-01"), "{query}: {:?}", rules(query));
        }
    }

    #[test]
    fn a_search_saves_as_the_rules_a_smart_filter_can_hold() {
        let saved = |query: &str| as_filter(&parsed(query).0);
        let (all, rules) = saved("sans -arial is:variable").expect("plain, minus and filter words");
        assert!(all, "every rule has to match");
        assert_eq!(rules.len(), 3);
        assert!(rules.iter().any(|r| r.op == Op::NotContains), "the minus word is turned round: {rules:?}");
        let (all, rules) = saved("+arial +lato").expect("plus words alone");
        assert!(!all && rules.len() == 2, "plus words alone are any of the rules");
        assert!(saved("sans +arial +lato").is_none(), "plus words beside others need both kinds of filter");
        assert!(saved("in:posters").is_none() && saved("style:bold").is_none(), "no rule says these");
        assert!(saved("-added:2026-12").is_none(), "a range can't be turned round in one rule");
        // What docs/search.md says of saving.
        for kept in [
            "name:sans",
            "=arial",
            "by:frutiger",
            "foundry:adobe",
            "format:otf",
            "script:arabic",
            "category:serif",
            "-category:serif",
            "styles:>6",
            "-styles:3",
            "added:7d",
            "added:2026-12",
            "is:favourite",
            "-is:favourite",
            "is:active",
            "-is:damaged",
            "-is:variable",
        ] {
            assert!(saved(kept).is_some(), "{kept} can be saved");
        }
        for lost in [
            "is:italic",
            "is:mono",
            "is:system",
            "is:store",
            "is:problem",
            "has:€",
            "tag:retro",
            "folder:a",
            "collection:b",
            "-added:7d",
            "-styles:>6",
            "+added:2026",
            "is:sparkly",
            "sans -is:sparkly",
            "+arial +is:sparkly",
        ] {
            assert!(saved(lost).is_none(), "{lost} can't be saved");
        }
    }
}
