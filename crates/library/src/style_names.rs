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
            ("XLt It", "ExtraLight Italic"),
            ("BoldIt", "Bold Italic"),
            ("Condensed Bd", "Condensed Bold"),
        ] {
            assert_eq!(spelled_out(short), full, "{short}");
        }
    }

    #[test]
    fn spelled_out_and_unknown_style_names_stay_as_they_are() {
        for style in ["Regular", "Bold Italic", "SemiBold", "ExtraLight", "Caption", "W3", "Book Oblique", "Display", "45 Light", "Retina", ""] {
            assert_eq!(spelled_out(style), style, "{style}");
        }
    }
}
