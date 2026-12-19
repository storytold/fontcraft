//! The search box's language, which `docs/search.md` explains to users.
//!
//! A search is words a space apart. A plain word has to match; a word that starts with `-` must
//! not match; of the words that start with `+`, one has to match. A word can be a quoted phrase
//! (`"open sans"`), a whole family name (`=arial`) or a filter (`name:value`), and each of those
//! takes `-` and `+` too. A `-` or `+` inside a word is part of it, as in "Bebas-Neue".
//!
//! Filters read the same values as smart-filter rules, so most become [`Rule`]s that the query
//! engine runs the way it runs a smart filter's. Filter names are English, as the rule names in
//! the settings file are.

use chrono::{Datelike, Months, NaiveDate};
use craft::i18n::Folder;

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
    /// It has a glyph for each of these characters.
    Has(Vec<char>),
}

/// Why part of a search doesn't do what it looks like.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchProblem {
    /// `name:` isn't a filter; the word is searched as plain text.
    UnknownFilter(String),
    /// The filter doesn't know the value, so the word matches no family.
    UnknownValue {
        /// The filter's name.
        filter: String,
        /// The value it doesn't know.
        value: String,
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
        let (sign, rest) = match token.split_at_checked(1) {
            Some(("-", rest)) if !rest.is_empty() => (Sign::Not, rest),
            Some(("+", rest)) if !rest.is_empty() => (Sign::Any, rest),
            _ => (Sign::Must, token.as_str()),
        };
        let term = if let Some(name) = rest.strip_prefix('=') {
            let name = unquote(name);
            (!name.is_empty()).then(|| Term::Rules(vec![rule(Field::Name, Op::Is, name)]))
        } else if let Some((name, value)) = filter_parts(rest) {
            let value = unquote(value);
            if value.is_empty() {
                // A filter still being typed (`is:`) asks for nothing yet.
                None
            } else {
                match filter(folder, &name, value) {
                    Ok(term) => Some(term),
                    Err(problem @ SearchProblem::UnknownFilter(_)) => {
                        problems.push(problem);
                        text(folder, rest)
                    }
                    Err(problem) => {
                        problems.push(problem);
                        // An unknown value matches nothing, as a smart-filter rule with one does.
                        Some(Term::Rules(vec![rule(Field::Other(name), Op::Is, value)]))
                    }
                }
            }
        } else {
            text(folder, rest)
        };
        if let Some(term) = term {
            match sign {
                Sign::Must => search.all.push(term),
                Sign::Any => search.any.push(term),
                Sign::Not => search.none.push(term),
            }
        }
    }
    (search, problems)
}

/// `search` as a smart filter's rules and whether all of them have to match; `None` when a
/// smart filter can't hold it: `+` words beside other words, or a term no rule can say (a
/// style, a place by part of its name, where copies come from, needing attention, characters).
/// A plain word becomes a rule on the name, as saving a search always did.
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

/// The words of `query`: runs of non-space characters, a quoted phrase's spaces kept.
fn tokens(query: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for c in query.chars() {
        if is_quote(c) {
            quoted = !quoted;
            current.push(c);
        } else if c.is_whitespace() && !quoted {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn is_quote(c: char) -> bool {
    matches!(c, '"' | '\u{201c}' | '\u{201d}')
}

/// `text` without the quotes around it; a phrase still being typed has only the first.
fn unquote(text: &str) -> &str {
    let text = text.strip_prefix(is_quote).unwrap_or(text);
    text.strip_suffix(is_quote).unwrap_or(text).trim()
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

/// The term of filter `name` with `value`.
fn filter(folder: &Folder, name: &str, value: &str) -> Result<Term, SearchProblem> {
    let unknown = || SearchProblem::UnknownValue { filter: name.to_owned(), value: value.to_owned() };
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
        "is" => is(value).ok_or_else(unknown)?,
        "format" => {
            let known = FORMATS.iter().any(|(format, _)| format.eq_ignore_ascii_case(value));
            if !known {
                return Err(unknown());
            }
            Term::Rules(vec![rule(Field::Format, Op::Is, value)])
        }
        "script" => Term::Rules(vec![rule(Field::Script, Op::Is, script_code_of(value).ok_or_else(unknown)?)]),
        "category" => Term::Rules(vec![rule(Field::Category, Op::Is, category(value).ok_or_else(unknown)?.id())]),
        "styles" => Term::Rules(vec![styles(value).ok_or_else(unknown)?]),
        "added" => Term::Rules(added(value).ok_or_else(unknown)?),
        "has" => {
            let mut chars: Vec<char> = value.chars().filter(|c| !c.is_whitespace()).collect();
            chars.sort_unstable();
            chars.dedup();
            Term::Has(chars)
        }
        _ => return Err(SearchProblem::UnknownFilter(name.to_owned())),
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

/// The rule of `styles:value`: a number, or a number after `>`, `>=`, `<` or `<=`.
fn styles(value: &str) -> Option<Rule> {
    let number = |text: &str| text.trim().parse::<u32>().ok();
    let (op, wanted) = if let Some(n) = value.strip_prefix(">=") {
        (Op::After, number(n)?.checked_sub(1)?)
    } else if let Some(n) = value.strip_prefix("<=") {
        (Op::Before, number(n)?.checked_add(1)?)
    } else if let Some(n) = value.strip_prefix('>') {
        (Op::After, number(n)?)
    } else if let Some(n) = value.strip_prefix('<') {
        (Op::Before, number(n)?)
    } else {
        (Op::Is, number(value)?)
    };
    Some(rule(Field::Styles, op, &wanted.to_string()))
}

/// The rules of `added:value`: a span back from today (`7d`, `2w`, `3m`, `1y`), a day (`2026-12-05`), a month (`2026-12`) or a year (`2026`), and a day after `>` or
/// `<`.
fn added(value: &str) -> Option<Vec<Rule>> {
    let after = |day: NaiveDate| rule(Field::Added, Op::After, &day.to_string());
    let before = |day: NaiveDate| rule(Field::Added, Op::Before, &day.to_string());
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
        assert!(matches!(&search.all[1], Term::Rules(rules) if matches!(rules[0].field, Field::Other(_))), "{search:?}");
        assert!(matches!(&search.all[2], Term::Text(_)), "a time is no filter");
        assert!(parsed("is:").0.is_empty() && parsed("is:").1.is_empty(), "a filter being typed asks for nothing yet");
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
    }
}
