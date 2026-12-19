//! Sample text: the text a family shows, chosen from the scripts it covers, and the sample bar's
//! presets.

use craft::i18n::{Direction, base_direction, direction};
use craft_font_library::traits::{SCRIPT_EMOJI, SCRIPT_LATIN, script_codes};

use crate::prefs::{LibraryView, SampleAlign};

/// The English pangram, the sample for Latin.
pub const PANGRAM: &str = "The quick brown fox jumps over the lazy dog";
/// The Samples menu's Latin texts, each named in the menu by itself: pangrams in English, German
/// and French, and the word type designers proof spacing with.
pub const SENTENCES: [&str; 7] = [
    PANGRAM,
    "Pack my box with five dozen liquor jugs.",
    "Sphinx of black quartz, judge my vow.",
    "How vexingly quick daft zebras jump!",
    "Zwölf Boxkämpfer jagen Viktor quer über den großen Sylter Deich.",
    "Portez ce vieux whisky au juge blond qui fume.",
    "Handgloves",
];
/// The Latin alphabet in capitals.
pub const UPPER_CASE: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
/// The Latin alphabet in small letters.
pub const LOWER_CASE: &str = "abcdefghijklmnopqrstuvwxyz";
/// Digits, punctuation and common symbols.
pub const NUMERALS: &str = "0123456789 .,:;!? “” ‘’ ()[]{} &@#%*/ $€£¥";

/// The Hebrew pangram.
const HEBREW: &str = "דג סקרן שט בים מאוכזב ולפתע מצא חברה";

/// The Samples menu's right-to-left texts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RightToLeft {
    /// An Arabic pangram.
    Arabic,
    /// The opening line of the Shahnameh.
    Persian,
    /// The first sentence of the Universal Declaration of Human Rights.
    Urdu,
    /// The Hebrew pangram.
    Hebrew,
    /// An Arabic greeting with Latin words, punctuation and digits in it.
    ArabicLatin,
}

impl RightToLeft {
    /// Every text, in the order of the menu.
    pub const ALL: [RightToLeft; 5] = [RightToLeft::Arabic, RightToLeft::Persian, RightToLeft::Urdu, RightToLeft::Hebrew, RightToLeft::ArabicLatin];

    /// The text.
    pub fn text(self) -> &'static str {
        match self {
            RightToLeft::Arabic => "نص حكيم له سر قاطع وذو شأن عظيم مكتوب على ثوب أخضر ومغلف بجلد أزرق",
            RightToLeft::Persian => "به نام خداوند جان و خرد کزین برتر اندیشه برنگذرد",
            RightToLeft::Urdu => "تمام انسان آزاد اور حقوق و عزت کے اعتبار سے برابر پیدا ہوئے ہیں۔",
            RightToLeft::Hebrew => HEBREW,
            RightToLeft::ArabicLatin => "مرحبا بالعالم — Hello, world! 123",
        }
    }
}

/// Sentences by ISO 15924 script, for families without Latin.
const BY_SCRIPT: &[(&str, &str)] = &[
    ("Arab", "صف خلق خود كمثل الشمس إذ بزغت يحظى الضجيع بها نجلاء معطار"),
    ("Beng", "সমস্ত মানুষ স্বাধীনভাবে সমান মর্যাদা এবং অধিকার নিয়ে জন্মগ্রহণ করে"),
    ("Cyrl", "Съешь же ещё этих мягких французских булок, да выпей чаю"),
    ("Deva", "सभी मनुष्यों को गौरव और अधिकारों के मामले में जन्मजात स्वतन्त्रता प्राप्त है"),
    ("Grek", "Ξεσκεπάζω την ψυχοφθόρα βδελυγμία"),
    ("Hang", "다람쥐 헌 쳇바퀴에 타고파"),
    ("Hebr", HEBREW),
    ("Hira", "いろはにほへと ちりぬるを 色は匂へど 散りぬるを"),
    ("Kana", "いろはにほへと ちりぬるを 色は匂へど 散りぬるを"),
    ("Hani", "天地玄黄，宇宙洪荒。日月盈昃，辰宿列张。"),
    ("Taml", "மனிதப் பிறவியினர் சகலரும் சுதந்திரமாகவே பிறக்கின்றனர்"),
    ("Thai", "เป็นมนุษย์สุดประเสริฐเลิศคุณค่า"),
    ("Zsym", "← ↑ → ↓ ★ ☆ ✓ ✗ ♠ ♣ ♥ ♦"),
    ("Zmth", "∑ ∏ ∫ √ ∞ ≤ ≥ ≠ ± × ÷ ∂"),
    ("Zsye", "😀 👍 ❤ 🌍 🎉 🍕"),
];

/// The scripts written right to left, by ISO 15924 code.
const RTL_CODES: &[&str] = &["Adlm", "Arab", "Hebr", "Mand", "Nkoo", "Rohg", "Samr", "Syrc", "Thaa"];

/// The view's choices that change which sentence a family shows.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pick {
    /// Right to left: families that cover a right-to-left script show its sentence.
    pub rtl: bool,
}

impl Pick {
    /// What `view` chose.
    pub fn of(view: &LibraryView) -> Self {
        Pick { rtl: view.rtl }
    }
}

/// Whether `text` is one of the Samples menu's texts. A language choice replaces a preset, never
/// text the user typed.
pub fn is_preset(text: &str) -> bool {
    SENTENCES.contains(&text)
        || [UPPER_CASE, LOWER_CASE, NUMERALS].contains(&text)
        || RightToLeft::ALL.iter().any(|preset| preset.text() == text)
        || BY_SCRIPT.iter().any(|(_, sentence)| *sentence == text)
}

/// The sample text and reading direction choosing the language `code` (an ISO 15924 script code,
/// any case; empty for any language) gives when the sample text is `text`: the script's sentence
/// in place of an empty text or a preset, and right to left for a right-to-left script. Any
/// language, or a script without a sentence, takes a preset away, so each family shows its own
/// sample.
pub fn for_language(code: &str, text: &str) -> (String, bool) {
    let code = code.trim();
    let rtl = RTL_CODES.iter().any(|rtl| rtl.eq_ignore_ascii_case(code));
    let replaceable = text.is_empty() || is_preset(text);
    if !replaceable {
        return (text.to_owned(), rtl);
    }
    let sentence = if code.eq_ignore_ascii_case("Latn") { Some(PANGRAM) } else { for_script(code) };
    (sentence.unwrap_or_default().to_owned(), rtl)
}

/// The scripts the Samples menu offers a sentence for, in the order of its list.
pub const SCRIPTS: [&str; 12] = ["Arab", "Beng", "Cyrl", "Deva", "Grek", "Hang", "Hebr", "Hira", "Hani", "Taml", "Thai", "Zsym"];

/// A sentence in the ISO 15924 script `script`, in any case.
pub fn for_script(script: &str) -> Option<&'static str> {
    BY_SCRIPT.iter().find(|(code, _)| code.eq_ignore_ascii_case(script)).map(|(_, text)| *text)
}

/// The sample of a family that covers the script set `scripts` (bits of
/// `craft_font_library::traits`) and maps the characters `own` (its own-character sample, empty
/// when it has none), when the sample text is `text`: `text` whenever it is not empty, since the
/// families that can't show it are left out or shown dimmed. With an empty text, its own sample:
/// the pangram for a family with Latin or whose scripts are not known yet, else a sentence in the
/// first of its scripts there is one for, else `own`, so a sample never comes out as boxes. With
/// `pick.rtl`, a family that covers a right-to-left script gives that script's sentence in place
/// of any text that doesn't run right to left itself, as a right-to-left font is shown in its own
/// script.
pub fn for_family<'a>(text: &'a str, scripts: u128, own: &'a str, pick: Pick) -> &'a str {
    if pick.rtl
        && base_direction(text) != Some(Direction::Rtl)
        && let Some(sentence) = rtl_sentence(scripts)
    {
        return sentence;
    }
    if !text.is_empty() {
        return text;
    }
    // An emoji font often carries a few ASCII characters, which the Latin sample would draw as boxes.
    if scripts & SCRIPT_EMOJI != 0 {
        return for_script("Zsye").unwrap_or(PANGRAM);
    }
    if scripts & SCRIPT_LATIN != 0 || (scripts == 0 && own.is_empty()) {
        return PANGRAM;
    }
    let sentence = script_codes().filter(|(_, bit)| scripts & bit != 0).find_map(|(code, _)| for_script(code));
    sentence.or_else(|| Some(own).filter(|own| !own.is_empty())).unwrap_or(PANGRAM)
}

/// Where a sample `text` sits with the view's alignment `align`: with `pick.rtl`, text that doesn't
/// run right to left moves to the other side (the start and the end swap) and keeps its own
/// direction, so every sample keeps to the right as a right-to-left one does.
pub fn align_for(align: SampleAlign, text: &str, pick: Pick) -> SampleAlign {
    if pick.rtl && base_direction(text) != Some(Direction::Rtl) { align.mirrored() } else { align }
}

/// The sentence of the first script that runs right to left, as craft's language data says, among
/// the scripts `scripts` covers that have a sentence.
fn rtl_sentence(scripts: u128) -> Option<&'static str> {
    script_codes()
        .filter(|(_, bit)| scripts & bit != 0)
        .filter(|(code, _)| direction(&format!("und-{code}")) == Direction::Rtl)
        .find_map(|(code, _)| for_script(code))
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_font_library::traits::{SCRIPT_ARABIC, SCRIPT_CYRILLIC, SCRIPT_GREEK, SCRIPT_HEBREW};

    #[test]
    fn typed_text_shows_in_every_family_and_an_empty_one_follows_the_scripts_a_family_covers() {
        let mine = "Hamburgefonstiv";
        for scripts in [SCRIPT_LATIN, SCRIPT_CYRILLIC, SCRIPT_LATIN | SCRIPT_EMOJI, 0] {
            assert_eq!(for_family(mine, scripts, "ᚠ", Pick { rtl: true }), mine);
        }
        assert_eq!(for_family("", SCRIPT_LATIN, "", Pick::default()), PANGRAM);
        assert_eq!(for_family("", 0, "", Pick::default()), PANGRAM);
        let cyrillic = for_family("", SCRIPT_CYRILLIC, "", Pick::default());
        assert!(cyrillic.chars().any(|c| ('\u{400}'..='\u{4FF}').contains(&c)));
        // The first covered script with a sentence: Greek comes before Cyrillic.
        assert!(for_family("", SCRIPT_CYRILLIC | SCRIPT_GREEK, "", Pick::default()).chars().any(|c| ('\u{370}'..='\u{3FF}').contains(&c)));
        // An emoji font with incidental ASCII still gets the emoji sample.
        assert!(for_family("", SCRIPT_LATIN | SCRIPT_EMOJI, "", Pick::default()).contains('😀'));
        // A family none of whose scripts has a sentence shows its own characters; Latin still wins.
        assert_eq!(for_family("", 1 << 100, "ᚠ ᚢ ᚦ", Pick::default()), "ᚠ ᚢ ᚦ");
        assert_eq!(for_family("", SCRIPT_LATIN, "ᚠ", Pick::default()), PANGRAM);
        // Right to left, a family that covers Arabic shows the Arabic sentence.
        let arabic = |text: &str| text.chars().any(|c| ('\u{600}'..='\u{6FF}').contains(&c));
        assert!(arabic(for_family("", SCRIPT_LATIN | SCRIPT_ARABIC, "", Pick { rtl: true })));
        assert!(!arabic(for_family("", SCRIPT_LATIN | SCRIPT_ARABIC, "", Pick::default())));
    }

    /// Right to left on, a family for a right-to-left script shows that script in place of any
    /// text that doesn't run right to left; text that does, and every other family, stay as typed.
    #[test]
    fn right_to_left_shows_a_right_to_left_family_in_its_own_script() {
        let on = Pick { rtl: true };
        let typed = "Hamburgefonstiv";
        let shown = for_family(typed, SCRIPT_LATIN | SCRIPT_ARABIC, "", on);
        assert_ne!(shown, typed, "an Arabic family leaves Latin text for its own script");
        assert_eq!(base_direction(shown), Some(Direction::Rtl), "and that script runs right to left");
        let hebrew = for_family(typed, SCRIPT_HEBREW, "", on);
        assert_eq!(base_direction(hebrew), Some(Direction::Rtl), "a Hebrew family too");
        assert_ne!(hebrew, shown, "each in its own script");
        assert_eq!(for_family(typed, SCRIPT_LATIN | SCRIPT_GREEK, "", on), typed, "a family without one shows the text");
        let arabic = RightToLeft::Arabic.text();
        assert_eq!(for_family(arabic, SCRIPT_LATIN | SCRIPT_ARABIC, "", on), arabic, "right-to-left text stays as typed");
        assert_eq!(for_family(typed, SCRIPT_LATIN | SCRIPT_ARABIC, "", Pick::default()), typed, "off, the text shows");
    }

    /// Right to left on, a sample that doesn't read right to left moves to the other side and a
    /// right-to-left one keeps its side; off, every sample keeps the view's alignment.
    #[test]
    fn right_to_left_moves_other_samples_to_the_other_side() {
        let on = Pick { rtl: true };
        for align in [SampleAlign::Start, SampleAlign::End, SampleAlign::JustifyStart, SampleAlign::Centre] {
            assert_eq!(align_for(align, PANGRAM, on), align.mirrored());
            assert_eq!(align_for(align, RightToLeft::Arabic.text(), on), align);
            assert_eq!(align_for(align, PANGRAM, Pick::default()), align);
        }
        assert_ne!(SampleAlign::Start.mirrored(), SampleAlign::Start, "the start moves");
        assert_eq!(SampleAlign::Centre.mirrored(), SampleAlign::Centre, "the centre stays");
    }

    #[test]
    fn a_language_replaces_a_preset_but_never_typed_text() {
        let (hebrew, rtl) = for_language("hebr", "");
        assert!(rtl && hebrew.chars().any(|c| ('\u{590}'..='\u{5FF}').contains(&c)));
        let (greek, rtl) = for_language("Grek", &hebrew);
        assert!(!rtl && greek.chars().any(|c| ('\u{370}'..='\u{3FF}').contains(&c)));
        assert_eq!(for_language("Arab", "Hello"), ("Hello".to_owned(), true));
        assert_eq!(for_language("", &greek), (String::new(), false));
        assert_eq!(for_language("", "Hello"), ("Hello".to_owned(), false));
    }
}
