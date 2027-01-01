//! What language a message is in, and whether to offer its translation.
//!
//! Two judges: the language identification model of fastText (lid.176.ftz, CC BY-SA 3.0, handed
//! over by the app and used as it is), and on Apple devices the system's own, which is much
//! better with short texts but does not know every language here. Short messages are hard for
//! both, so the rule ([`offer`]) is strict: a button missing under a message costs little, the
//! menu has it anyway; a button under a message in the reader's own language is a nuisance.

use std::collections::HashMap;

use fasttext::FastText;
use sha2::{Digest, Sha256};

use crate::{err, packs, Result};

const MODEL_SHA256: &str = "8f3472cfe8738a7b6099e8e999c3cbfae0dcd15696aac7d7738a8039db603e83";

/// How likely each language is, 0 to 1; codes of the app.
pub type Scores = HashMap<String, f64>;

/// Languages without models that a text may well be in. They have to be told apart from the ones
/// that have some: Slovenian must not pass for Croatian.
const OTHERS: [&str; 25] =
    ["am", "az", "be", "ca", "et", "eu", "ga", "gl", "gu", "hy", "is", "ka", "kk", "kn", "ky", "lt", "mk", "ml", "mn", "mr", "pa", "sl", "sw", "uz", "af"];

/// Languages the system's judge of Apple devices does not know, of those with models.
const NOT_APPLE: [&str; 4] = ["fil", "lv", "sq", "sr-Latn"];

/// The code of the app for one of fastText or of Apple; None for a language nobody asks about.
fn code(label: &str, chinese: &str) -> Option<String> {
    let c = match label {
        "no" | "nn" | "nb" => "nb",
        "bs" | "sh" | "hr" => "hr",
        "sr" => "sr-Latn",
        "tl" => "fil",
        "iw" => "he",
        "zh" | "yue" | "wuu" => chinese,
        "zh-Hans" => "zh",
        l => l,
    };
    (packs::has(c) || OTHERS.contains(&c)).then(|| c.to_string())
}

/// Languages whose readers read the others of the group as well: no translation between them.
fn family(lang: &str) -> &str {
    match lang {
        "zh-Hant" => "zh",
        "sr-Latn" => "hr",
        l => l,
    }
}

fn same(a: &str, b: &str) -> bool {
    family(a) == family(b)
}

/// The Chinese a text is written in, by characters that only one of the two has.
fn chinese(text: &str) -> &'static str {
    const TRADITIONAL: &str = "們個來這說時國會對學過還沒麼為樣後點開關長問間見話語請謝讓電車東門買賣錢實現愛聽寫讀書嗎氣發機當經動應幾從兩給認識覺頭";
    const SIMPLIFIED: &str = "们个来这说时国会对学过还没么为样后点开关长问间见话语请谢让电车东门买卖钱实现爱听写读书吗气发机当经动应几从两给认识觉头";
    let count = |set: &str| text.chars().filter(|c| set.contains(*c)).count();
    if count(TRADITIONAL) > count(SIMPLIFIED) { "zh-Hant" } else { "zh" }
}

pub struct Detector(FastText);

impl Detector {
    /// Takes the model file; any other content is refused.
    pub fn new(model: &[u8]) -> Result<Self> {
        let sha: String = Sha256::digest(model).iter().map(|b| format!("{b:02x}")).collect();
        if sha != MODEL_SHA256 {
            return err("damaged", "this is not the language identification model");
        }
        FastText::load(&mut &model[..]).map(Self).or_else(|e| err("damaged", e))
    }

    /// `words`: a text without what has no language (crate::message::words).
    pub fn scores(&self, words: &str) -> Scores {
        let low = words.to_lowercase();
        let chinese = chinese(words);
        let mut out = Scores::new();
        for p in self.0.predict(&low, 176, 0.0) {
            if let Some(c) = code(p.label.trim_start_matches("__label__"), chinese) {
                *out.entry(c).or_default() += f64::from(p.prob);
            }
        }
        let sum: f64 = out.values().sum();
        out.values_mut().for_each(|p| *p /= sum.max(1e-9));
        out
    }
}

/// The word of Apple's judge in the codes of the app.
pub fn from_apple(hypotheses: &HashMap<String, f64>, words: &str) -> Scores {
    let mut out = Scores::new();
    for (label, p) in hypotheses {
        if let Some(c) = code(label, chinese(words)) {
            *out.entry(c).or_default() += p;
        }
    }
    out
}

fn best(scores: &Scores, wanted: impl Fn(&str) -> bool) -> Option<(&str, f64)> {
    // By name when equal, so that the answer does not change from one run to the next.
    scores.iter().filter(|(l, _)| wanted(l)).map(|(l, p)| (l.as_str(), *p)).max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(a.0)))
}

/// Both judges in one: Apple's where there is one, except for the languages it does not know.
pub fn combine(apple: Option<Scores>, own_model: Scores) -> Scores {
    let Some(apple) = apple.filter(|a| !a.is_empty()) else { return own_model };
    match best(&own_model, |_| true) {
        Some((l, p)) if p >= SURE && (NOT_APPLE.contains(&l) || OTHERS.contains(&l)) && best(&apple, |_| true).is_none_or(|(a, p)| p < SURE || !same(a, l)) => own_model,
        _ => apple,
    }
}

/// The language of a message has to be this likely for its translation to be offered,
const SURE: f64 = 0.8;
/// each language the user reads at most this likely,
const HARDLY: f64 = 0.02;
/// and the text this many words long.
pub const MIN_WORDS: usize = 3;

/// Whether to offer the translation of a message, and from what language. `words` is the length of
/// the text that was judged, `own` the languages the user reads, `to` the one to translate into.
pub fn offer(scores: &Scores, words: usize, own: &[String], to: &str) -> Option<(String, f64)> {
    let (lang, sure) = best(scores, |_| true)?;
    let read = |l: &str| same(l, to) || own.iter().any(|o| same(o, l));
    let mine: f64 = scores.iter().filter(|(l, _)| read(l)).map(|(_, p)| p).sum();
    (words >= MIN_WORDS && sure >= SURE && mine <= HARDLY && !read(lang) && packs::legs(lang, to).is_some()).then(|| (lang.to_string(), sure))
}

/// The likeliest language to translate from when the user asked for it: they see that the text is
/// not in theirs, so their own languages are out of the question. None when nothing speaks for
/// another one.
pub fn guess(scores: &Scores, own: &[String], to: &str) -> Option<(String, f64)> {
    let (lang, p) = best(scores, |l| !same(l, to) && !own.iter().any(|o| same(o, l)))?;
    (p >= 0.05 && packs::legs(lang, to).is_some()).then(|| (lang.to_string(), p))
}

/// The language to translate from when the user picked the one to translate into for this text:
/// any other may be it, also one the user reads. None when the text is surely in the picked
/// language already, or when nothing speaks for another one.
pub fn source(scores: &Scores, to: &str) -> Option<(String, f64)> {
    let there = best(scores, |_| true).is_some_and(|(l, p)| same(l, to) && p >= SURE);
    if there { None } else { guess(scores, &[], to) }
}

/// A message of at most this many words that could not be told alone is judged once more,
/// together with the ones before it.
pub const FEW_WORDS: usize = 5;

/// The words to judge a message by: its own, or, when they are too few, together with those of the
/// messages the same person sent just before.
pub fn sample(own: &str, before: &[String]) -> String {
    if !own.is_empty() && crate::message::count(own) < MIN_WORDS { with(own, before) } else { own.to_string() }
}

fn with(own: &str, before: &[String]) -> String {
    let mut out = own.to_string();
    for b in before.iter().filter(|b| !b.is_empty()).take(2) {
        out = format!("{b} {out}");
    }
    out
}

/// The language a short message leans to when that was not sure enough for an offer: one the user
/// does not read. `words`: the message's own. With it the message is worth judging again together
/// with what the same person wrote before ([`wider`], [`offer_leaning`]).
pub fn lean(scores: &Scores, words: usize, own: &[String], to: &str) -> Option<String> {
    if !(MIN_WORDS..=FEW_WORDS).contains(&words) || offer(scores, words, own, to).is_some() {
        return None;
    }
    let (lang, _) = best(scores, |_| true)?;
    let read = same(lang, to) || own.iter().any(|o| same(o, lang));
    (!read && packs::legs(lang, to).is_some()).then(|| lang.to_string())
}

/// The words of a short message together with those before it; None when there are none before.
pub fn wider(own: &str, before: &[String]) -> Option<String> {
    let out = with(own, before);
    (out != own).then_some(out)
}

/// The offer for a short message judged together with the ones before it: only for the language
/// its own words lean to, so that a few words in the user's language after a foreign sentence get
/// none.
pub fn offer_leaning(wide: &Scores, wide_words: usize, lean: &str, own: &[String], to: &str) -> Option<(String, f64)> {
    offer(wide, wide_words, own, to).filter(|(l, _)| same(l, lean))
}

/// The language of a text and how likely it is, when that is sure enough to offer a translation.
pub fn detect(detector: &Detector, text: &str, own: &[String], to: &str) -> Option<(String, f64)> {
    let words = crate::message::words(text, &[]);
    offer(&detector.scores(&words), crate::message::count(&words), own, to)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scores(v: &[(&str, f64)]) -> Scores {
        v.iter().map(|(l, p)| (l.to_string(), *p)).collect()
    }

    fn own(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn offered(v: &[(&str, f64)], words: usize, reads: &[&str], to: &str) -> Option<String> {
        offer(&scores(v), words, &own(reads), to).map(|(l, _)| l)
    }

    #[test]
    fn a_short_unsure_message_is_judged_again_with_the_ones_before() {
        let ro = ["ro".to_string()];
        let unsure = scores(&[("en", 0.66), ("nl", 0.3)]);
        assert_eq!(offer(&unsure, 5, &ro, "ro"), None);
        assert_eq!(lean(&unsure, 5, &ro, "ro").as_deref(), Some("en"));
        // Not a long one, not one that leans to the user's language, not one that has its offer.
        assert_eq!(lean(&unsure, 6, &ro, "ro"), None);
        assert_eq!(lean(&scores(&[("ro", 0.6), ("en", 0.4)]), 4, &ro, "ro"), None);
        assert_eq!(lean(&scores(&[("en", 0.95)]), 4, &ro, "ro"), None);
        let wide = scores(&[("en", 0.97)]);
        assert_eq!(offer_leaning(&wide, 12, "en", &ro, "ro").map(|(l, _)| l).as_deref(), Some("en"));
        // The ones before are in another language than the message leans to.
        assert_eq!(offer_leaning(&wide, 12, "de", &ro, "ro"), None);
        assert_eq!(wider("on my way", &["see you there".to_string()]).as_deref(), Some("see you there on my way"));
        assert_eq!(wider("on my way", &[]), None);
        assert_eq!(sample("I am on my way", &["see you there".to_string()]), "I am on my way");
    }

    #[test]
    fn a_translation_is_offered_only_when_it_is_sure() {
        let en = [("en", 0.97), ("de", 0.02), ("ro", 0.01)];
        assert_eq!(offered(&en, 5, &["ro"], "ro").as_deref(), Some("en"));
        assert_eq!(offered(&en, 3, &["ro"], "ro").as_deref(), Some("en"));
        // Too short.
        assert_eq!(offered(&en, 2, &["ro"], "ro"), None);
        // Not sure enough.
        assert_eq!(offered(&[("en", 0.79), ("de", 0.21)], 9, &["ro"], "ro"), None);
        // It may be the user's own language after all.
        assert_eq!(offered(&[("it", 0.9), ("ro", 0.05)], 9, &["ro"], "ro"), None);
        assert_eq!(offered(&[("it", 0.9), ("ro", 0.015), ("es", 0.015)], 9, &["ro", "es"], "ro"), None);
        assert_eq!(offered(&[], 9, &["ro"], "ro"), None);
    }

    #[test]
    fn languages_the_user_reads_are_never_offered() {
        assert_eq!(offered(&[("en", 1.0)], 9, &["ro", "en"], "ro"), None);
        assert_eq!(offered(&[("ro", 1.0)], 9, &["ro"], "ro"), None);
        // Nor the one to translate into, whatever the list says.
        assert_eq!(offered(&[("ro", 1.0)], 9, &[], "ro"), None);
        assert_eq!(offered(&[("sr-Latn", 1.0)], 9, &["hr"], "hr"), None);
        assert_eq!(offered(&[("zh-Hant", 1.0)], 9, &["zh"], "zh"), None);
    }

    #[test]
    fn languages_without_a_model_are_never_offered() {
        for l in ["sl", "sw", "kk", "am", "uz", "xx"] {
            assert_eq!(offered(&[(l, 1.0)], 9, &["ro"], "ro"), None);
        }
        // The app's language may have none either.
        assert_eq!(offered(&[("en", 1.0)], 9, &["sw"], "sw"), None);
        assert_eq!(offered(&[("de", 1.0)], 9, &["en"], "en").as_deref(), Some("de"));
    }

    #[test]
    fn when_the_user_asks_the_likeliest_foreign_language_is_taken() {
        let s = scores(&[("ro", 0.5), ("it", 0.3), ("en", 0.2)]);
        assert_eq!(guess(&s, &own(&["ro"]), "ro").unwrap().0, "it");
        assert_eq!(guess(&s, &own(&["ro", "it"]), "ro").unwrap().0, "en");
        assert_eq!(guess(&scores(&[("ro", 0.99), ("it", 0.01)]), &own(&["ro"]), "ro"), None);
        assert_eq!(guess(&scores(&[("sl", 0.9), ("hr", 0.1)]), &own(&["ro"]), "ro"), None);
    }

    #[test]
    fn when_the_user_picks_the_language_any_other_one_may_be_the_source() {
        let from = |v: &[(&str, f64)], to: &str| source(&scores(v), to).map(|(l, _)| l);
        assert_eq!(from(&[("en", 0.97), ("de", 0.03)], "ro").as_deref(), Some("en"));
        assert_eq!(from(&[("it", 0.5), ("ro", 0.3), ("es", 0.2)], "it").as_deref(), Some("ro"));
        // It is in the picked language already, or in the other script of it.
        assert_eq!(from(&[("en", 0.85), ("de", 0.15)], "en"), None);
        assert_eq!(from(&[("zh", 0.9), ("ja", 0.1)], "zh-Hant"), None);
        // Nothing to go by, or a language without models.
        assert_eq!(from(&[], "ro"), None);
        assert_eq!(from(&[("sl", 0.9), ("hr", 0.1)], "ro"), None);
    }

    #[test]
    fn short_messages_are_judged_with_the_ones_before() {
        let before = own(&["are you coming", "we are waiting", "older"]);
        assert_eq!(sample("hurry up", &before), "we are waiting are you coming hurry up");
        assert_eq!(sample("hurry up my friend", &before), "hurry up my friend");
        // Nothing to judge stays nothing: an emoji after a text is not a text.
        assert_eq!(sample("", &before), "");
        assert_eq!(sample("ok", &own(&["", "sure"])), "sure ok");
    }

    #[test]
    fn apples_word_counts_except_for_what_it_does_not_know() {
        let apple = |v: &[(&str, f64)]| Some(from_apple(&v.iter().map(|(l, p)| (l.to_string(), *p)).collect(), ""));
        let top = |s: Scores| best(&s, |_| true).unwrap().0.to_string();
        assert_eq!(top(combine(apple(&[("en", 0.9)]), scores(&[("de", 0.9)]))), "en");
        assert_eq!(top(combine(apple(&[("it", 0.9)]), scores(&[("sq", 0.95)]))), "sq");
        assert_eq!(top(combine(apple(&[("it", 0.9)]), scores(&[("sq", 0.5)]))), "it");
        assert_eq!(top(combine(apple(&[]), scores(&[("de", 0.9)]))), "de");
        assert_eq!(top(combine(None, scores(&[("de", 0.9)]))), "de");
        assert_eq!(top(from_apple(&HashMap::from([("nb".into(), 0.5), ("zh-Hant".into(), 0.6)]), "")), "zh-Hant");
    }

    #[test]
    fn labels_become_codes_of_the_app() {
        let c = |l: &str| code(l, "zh");
        assert_eq!([c("no"), c("bs"), c("tl"), c("sr"), c("zh")].map(Option::unwrap), ["nb", "hr", "fil", "sr-Latn", "zh"]);
        assert_eq!((c("ceb"), c("war")), (None, None));
        assert_eq!((chinese("這個怎麼說"), chinese("这个怎么说"), chinese("你好")), ("zh-Hant", "zh", "zh"));
    }

    #[test]
    fn another_file_is_not_taken_for_the_model() {
        assert!(Detector::new(b"something else").err().unwrap().starts_with("damaged: "));
    }

    /// The model the apps carry; the mobile app has the same file among its assets.
    fn model() -> Detector {
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/data/lid.176.ftz");
        Detector::new(&std::fs::read(file).unwrap()).unwrap()
    }

    #[test]
    fn real_messages() {
        let d = model();
        let ro = own(&["ro"]);
        let lang = |text: &str| detect(&d, text, &ro, "ro").map(|(l, _)| l);
        for (text, expected) in [
            ("Are we still meeting tomorrow at the station? I can bring the documents.", "en"),
            ("Können wir uns morgen um 18:00 am Bahnhof treffen? https://a.example 👍", "de"),
            ("Holnap reggel találkozunk az állomáson, jó lesz úgy?", "hu"),
            ("今日は駅で会いましょう。書類を持ってきます。", "ja"),
            ("Завтра встретимся на вокзале, я принесу документы", "ru"),
            ("Nesër takohemi në stacion, do t'i sjell dokumentet me vete", "sq"),
        ] {
            assert_eq!(lang(text).as_deref(), Some(expected), "{text}");
        }
        for text in [
            "Ne vedem mâine la gară? Pot să aduc eu actele.",
            "ne vedem maine la gara, pot sa aduc eu actele",
            "ok",
            "👍👍👍",
            "https://en.wikipedia.example/wiki/This_is_an_english_title",
            "@john_smith_the_second",
            "`for i in range(10): print(i)`",
            "12.50 + 13 = 25.50",
            "",
        ] {
            assert_eq!(lang(text), None, "{text}");
        }
    }
}
