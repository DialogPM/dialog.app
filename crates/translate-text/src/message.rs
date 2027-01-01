//! What stands between a message and the engine. The engine knows sentences: of anything else in a
//! message (links, mentions, emoji, code, line breaks) it makes something else or drops it. So
//! only the sentences go through it, and the rest is put back around them.
//!
//! Numbers it mostly copies, but sometimes changes, and a wrong price or time is worse than a
//! clumsy sentence. Long ones are replaced by short ones it copies well, and back; and the result
//! says when its numbers are not those of the message ([`Translated::numbers_differ`]).

use std::ops::Range;

/// Longer messages are refused: they would keep a phone busy for a minute.
pub const MAX_CHARS: usize = 8_000;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Translated {
    pub text: String,
    /// The numbers in it are not the ones of the message, or it cannot be told.
    pub numbers_differ: bool,
    /// Where the mentions are now, in the order they were given; bytes.
    pub mentions: Vec<Range<usize>>,
}

/// Part of a message: a stretch of words, or something the engine must not see.
#[derive(Debug, Clone, PartialEq)]
struct Part {
    words: bool,
    at: Range<usize>,
}

pub(crate) fn is_emoji(c: char) -> bool {
    matches!(c as u32, 0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2B00..=0x2BFF | 0x2190..=0x21FF | 0x2300..=0x23FF | 0xFE0F | 0x200D | 0x20E3 | 0xE0020..=0xE007F)
}

/// Endings that make a word with a dot in it an address, when nothing else says so.
const DOMAINS: [&str; 14] = ["com", "net", "org", "ro", "eu", "io", "de", "uk", "fr", "it", "es", "hu", "pm", "app"];

/// Length of the link, address, mention or tag a word starts with; 0 when it is a word.
fn special(word: &str) -> usize {
    let lower = word.to_lowercase();
    let bare = word.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '"', '\'', '»', '”', '…']);
    let host = bare.split('/').next().unwrap_or_default();
    let address = host.is_ascii()
        && host.rsplit_once('.').is_some_and(|(name, end)| !name.is_empty() && (bare.contains('/') && end.len() >= 2 && end.bytes().all(|b| b.is_ascii_lowercase()) || DOMAINS.contains(&end) && !name.ends_with('.')));
    let mail = bare.split_once('@').is_some_and(|(a, b)| !a.is_empty() && b.contains('.'));
    let named = word.starts_with(['@', '#', '/']) && word[1..].starts_with(|c: char| c.is_alphanumeric() || c == '_');
    if lower.contains("://") || lower.starts_with("www.") || mail || address || named {
        bare.len()
    } else {
        0
    }
}

/// Length of a phone or account number, or a code like RO49AAAA1B31, that a word starts with: the
/// engine takes such a number for an amount or an age, and changes the words around it.
fn number_or_code(rest: &str) -> usize {
    let digits = |s: &str| s.bytes().filter(u8::is_ascii_digit).count();
    if rest.starts_with(['+', '0']) || rest.starts_with(|c: char| c.is_ascii_digit()) {
        let long = rest.find(|c: char| !(c.is_ascii_digit() || "+ -()/.".contains(c))).unwrap_or(rest.len());
        let long = rest[..long].trim_end_matches(|c: char| !c.is_ascii_digit());
        // Groups that begin with 0 or +, or seven digits in a row: not a price or a date.
        let row = rest.bytes().take_while(u8::is_ascii_digit).count();
        if row >= 7 {
            return row;
        }
        if digits(long) >= 7 && rest.starts_with(['+', '0']) && !long.contains(". ") {
            // A date such as 01.12.2026 has at most 8 digits and no space or plus.
            if long.starts_with('+') || long.contains(' ') || digits(long) > 8 {
                return long.len();
            }
        }
    }
    let word = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '-').unwrap_or(rest.len());
    let word = rest[..word].trim_end_matches('-');
    let code = word.len() >= 5 && digits(word) >= 3 && word.bytes().any(|b| b.is_ascii_uppercase()) && !word.bytes().any(|b| b.is_ascii_lowercase());
    if code { word.len() } else { 0 }
}

/// Length of the mark a line of a list, or a quote, starts with.
fn list_mark(line: &str) -> usize {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    for mark in ["- ", "• ", "* ", "– ", "— ", "> "] {
        if line.starts_with(mark) {
            return mark.len();
        }
    }
    let after = &line[digits..];
    if (1..=2).contains(&digits) && (after.starts_with(". ") || after.starts_with(") ")) { digits + 2 } else { 0 }
}

/// Length of a piece of code: `like this`, or between two lines of ```.
fn code(rest: &str) -> usize {
    if let Some(inside) = rest.strip_prefix("```") {
        return inside.find("```").filter(|&n| n > 0).map_or(0, |n| n + 6);
    }
    match rest.strip_prefix('`').and_then(|inside| Some((inside, inside.find('`')?))) {
        Some((inside, n)) if n > 0 && !inside[..n].contains('\n') => n + 2,
        _ => 0,
    }
}

/// `mentions` in order, not overlapping.
fn parts(text: &str, mentions: &[Range<usize>]) -> Vec<Part> {
    let mut out: Vec<Part> = Vec::new();
    let (mut start, mut i) = (0, 0);
    while i < text.len() {
        let rest = &text[i..];
        let c = rest.chars().next().expect("not at the end");
        let new_line = i == 0 || text[..i].ends_with('\n');
        let new_word = new_line || text[..i].ends_with(|c: char| c.is_whitespace() || "(\"'«„“[|*_~".contains(c)) || start == i;
        let until = |end: usize| mentions.iter().map(|m| m.start).find(|&s| s > i && s < i + end).map_or(end, |s| s - i);
        let n = if let Some(m) = mentions.iter().find(|m| m.start == i) {
            m.len()
        } else if c == '\n' || c == '\r' {
            1
        } else if rest.starts_with("||") {
            // Around text that stays hidden until it is tapped: it must not slip out.
            2
        } else if c == '`' {
            until(code(rest))
        } else if is_emoji(c) {
            until(rest.find(|c| !is_emoji(c)).unwrap_or(rest.len()))
        } else if new_line && list_mark(rest) > 0 {
            list_mark(rest)
        } else if new_word {
            let end = rest.find(|c: char| c.is_whitespace() || is_emoji(c)).unwrap_or(rest.len());
            match special(&rest[..until(end)]) {
                0 => until(number_or_code(rest)),
                n => n,
            }
        } else {
            0
        };
        if n > 0 {
            if start < i {
                out.push(Part { words: true, at: start..i });
            }
            out.push(Part { words: false, at: i..i + n });
            i += n;
            start = i;
        } else {
            i += c.len_utf8();
        }
    }
    if start < text.len() {
        out.push(Part { words: true, at: start..text.len() });
    }
    out
}

/// The words of a message and nothing else, to tell its language by.
pub fn words(text: &str, mentions: &[Range<usize>]) -> String {
    let mentions = tidy(text, mentions);
    let mut out: Vec<&str> = Vec::new();
    for p in parts(text, &mentions).iter().filter(|p| p.words) {
        out.extend(text[p.at.clone()].split_whitespace().map(|w| w.trim_matches(['*', '_', '~'])).filter(|w| w.chars().any(char::is_alphabetic)));
    }
    out.join(" ")
}

/// Scripts written without spaces between the words.
pub(crate) fn unspaced(c: char) -> bool {
    matches!(c as u32, 0x0E00..=0x0EFF | 0x1000..=0x109F | 0x1780..=0x17FF | 0x3040..=0x30FF | 0x3400..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x3FFFF)
}

/// How many words there are in what [`words`] gave; where they are not told apart, two characters
/// count as one.
pub fn count(words: &str) -> usize {
    words
        .split_whitespace()
        .map(|w| match w.chars().filter(|&c| unspaced(c)).count() {
            0 => 1,
            n => n.div_ceil(2),
        })
        .sum()
}

/// Ends a sentence where the scripts leave no space after it.
fn ends_alone(c: char) -> bool {
    matches!(c, '。' | '！' | '？' | '｡')
}

/// The sentences of a stretch of words, and the spaces between them: (sentence?, text).
fn sentences(text: &str) -> Vec<(bool, &str)> {
    let mut out = Vec::new();
    let mut push = |s: &'_ str, from: usize, to: usize| {
        let whole = &text[from..to];
        debug_assert_eq!(whole, s);
        let inner = whole.trim();
        if inner.is_empty() {
            out.push((false, from..to));
            return;
        }
        let lead = whole.len() - whole.trim_start().len();
        if lead > 0 {
            out.push((false, from..from + lead));
        }
        out.push((true, from + lead..from + lead + inner.len()));
        if from + lead + inner.len() < to {
            out.push((false, from + lead + inner.len()..to));
        }
    };
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let next = chars.peek().map(|&(_, n)| n);
        let stop = ends_alone(c) && !next.is_some_and(ends_alone) || matches!(c, '.' | '!' | '?' | '…' | '؟' | '۔' | '।') && next.is_some_and(char::is_whitespace);
        if stop {
            let end = i + c.len_utf8();
            push(&text[start..end], start, end);
            start = end;
        }
    }
    if start < text.len() {
        push(&text[start..], start, text.len());
    }
    out.into_iter().map(|(s, r)| (s, &text[r])).collect()
}

/// A digit of the scripts the models write numbers in.
fn digit(c: char) -> Option<char> {
    let zero = match c as u32 {
        n @ 0x30..=0x39 => n - 0x30,
        n @ 0x0660..=0x0669 => n - 0x0660,
        n @ 0x06F0..=0x06F9 => n - 0x06F0,
        n @ 0x0966..=0x096F => n - 0x0966,
        n @ 0x09E6..=0x09EF => n - 0x09E6,
        n @ 0x0BE6..=0x0BEF => n - 0x0BE6,
        n @ 0x0C66..=0x0C6F => n - 0x0C66,
        n @ 0x0E50..=0x0E59 => n - 0x0E50,
        n @ 0xFF10..=0xFF19 => n - 0xFF10,
        _ => return None,
    };
    char::from_digit(zero, 10)
}

/// The groups of digits of a text, sorted, without zeros in front: "09:30" and "9.30" are the same.
fn numbers(text: &str) -> Vec<String> {
    let plain: String = text.chars().map(|c| digit(c).unwrap_or(' ')).collect();
    let mut v: Vec<String> = plain.split_whitespace().map(|n| n.trim_start_matches('0').to_string()).collect();
    v.sort();
    v
}

/// Two-digit numbers the models copy as they are.
const STAND_INS: [&str; 7] = ["47", "58", "63", "74", "86", "92", "38"];

/// Puts stand-ins in the place of numbers of three digits or more: prices, phones, dates, hours
/// with their minutes. Returns what they stand for.
fn hide(text: &str) -> (String, Vec<(&'static str, String)>) {
    let b = text.as_bytes();
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    let mut free = STAND_INS.iter().filter(|s| !text.contains(**s));
    let (mut out, mut hidden, mut i) = (String::new(), Vec::new(), 0);
    while i < text.len() {
        let plus = b[i] == b'+' && digit(i + 1);
        if !plus && !digit(i) {
            let c = text[i..].chars().next().expect("not at the end");
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        let mut e = i + usize::from(plus);
        // "0721 123 456" and "1 250 000" are one number: groups of exactly three after a space.
        let group = |e: usize| b.get(e) == Some(&b' ') && digit(e + 1) && digit(e + 2) && digit(e + 3) && !digit(e + 4);
        while digit(e) || (b.get(e).is_some_and(|c| b".,:/-".contains(c)) && digit(e + 1)) || group(e) {
            e += 1;
        }
        let number = &text[i..e];
        let long = number.bytes().filter(u8::is_ascii_digit).count() > 2;
        match if long { free.next() } else { None } {
            Some(s) => {
                out.push_str(s);
                hidden.push((*s, number.to_string()));
            }
            None => out.push_str(number),
        }
        i = e;
    }
    (out, hidden)
}

/// The numbers back in their places; None when a stand-in did not come through exactly once.
fn show(text: &str, hidden: &[(&'static str, String)]) -> Option<String> {
    let mut out = String::new();
    let mut found = 0;
    let mut rest = text;
    while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let n = rest.bytes().take_while(u8::is_ascii_digit).count();
        match hidden.iter().find(|(s, _)| *s == &rest[..n]) {
            Some((_, number)) => {
                out.push_str(number);
                found += 1;
            }
            None => out.push_str(&rest[..n]),
        }
        rest = &rest[n..];
    }
    out.push_str(rest);
    let once = |s: &str| text.matches(s).count() == 1;
    (found == hidden.len() && hidden.iter().all(|(s, _)| once(s))).then_some(out)
}

/// Marks of bold, italic and struck text around a whole stretch: (mark, inside, mark).
fn peel(text: &str) -> (&str, &str, &str) {
    for mark in ["*", "_", "~"] {
        if let Some(inside) = text.strip_prefix(mark).and_then(|t| t.strip_suffix(mark)) {
            if !inside.is_empty() && !inside.contains(mark) && !inside.starts_with(char::is_whitespace) && !inside.ends_with(char::is_whitespace) {
                return (mark, inside, mark);
            }
        }
    }
    ("", text, "")
}

/// The same marks inside a sentence are left out of its translation: the engine would put them
/// anywhere.
fn without_marks(text: &str) -> String {
    let mut out = text.to_string();
    for mark in ['*', '_', '~'] {
        let mut from = 0;
        while let Some(open) = out[from..].find(mark).map(|n| n + from) {
            let before = out[..open].chars().next_back();
            let Some(close) = out[open + 1..].find(mark).map(|n| n + open + 1) else { break };
            let after = out[close + 1..].chars().next();
            let inside = &out[open + 1..close];
            let outside = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
            if outside(before) && outside(after) && !inside.is_empty() && inside.trim() == inside && !inside.contains('\n') {
                out.remove(close);
                out.remove(open);
                from = close - 1;
            } else {
                from = close;
            }
        }
    }
    out
}

/// What the models write differently from how the language is written today.
fn spelled(text: String, to: &str) -> String {
    match to {
        // Letters with a comma below, not the cedilla of old fonts.
        "ro" => text.chars().map(|c| match c { 'ş' => 'ș', 'ţ' => 'ț', 'Ş' => 'Ș', 'Ţ' => 'Ț', c => c }).collect(),
        "sr-Latn" => latin(&text),
        _ => text,
    }
}

/// Serbian in Latin letters.
fn latin(text: &str) -> String {
    const LETTERS: [(char, &str); 30] = [
        ('а', "a"), ('б', "b"), ('в', "v"), ('г', "g"), ('д', "d"), ('ђ', "đ"), ('е', "e"), ('ж', "ž"), ('з', "z"), ('и', "i"),
        ('ј', "j"), ('к', "k"), ('л', "l"), ('љ', "lj"), ('м', "m"), ('н', "n"), ('њ', "nj"), ('о', "o"), ('п', "p"), ('р', "r"),
        ('с', "s"), ('т', "t"), ('ћ', "ć"), ('у', "u"), ('ф', "f"), ('х', "h"), ('ц', "c"), ('ч', "č"), ('џ', "dž"), ('ш', "š"),
    ];
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let low = c.to_lowercase().next().unwrap_or(c);
        match LETTERS.iter().find(|(l, _)| *l == low) {
            Some((_, l)) if c == low => out.push_str(l),
            Some((_, l)) => {
                let mut l = l.chars();
                out.extend(l.next().into_iter().flat_map(char::to_uppercase));
                out.push_str(l.as_str());
            }
            None => out.push(c),
        }
    }
    out
}

/// Mentions that can be used: inside the text, at whole characters, in order, not overlapping.
/// The others come out empty.
fn tidy(text: &str, mentions: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut good: Vec<Range<usize>> = mentions.iter().filter(|m| m.start < m.end && text.get((*m).clone()).is_some()).cloned().collect();
    good.sort_by_key(|m| m.start);
    let mut end = 0;
    good.retain(|m| {
        let fits = m.start >= end;
        if fits {
            end = m.end;
        }
        fits
    });
    good
}

/// Translates a message. `run` gets one sentence at a time, and its error stops everything (the
/// message is no longer wanted, or the engine failed).
pub fn translate<E>(text: &str, mentions: &[Range<usize>], to: &str, mut run: impl FnMut(&str) -> Result<String, E>) -> Result<Translated, E> {
    let good = tidy(text, mentions);
    let mut out = Translated::default();
    let mut moved: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    for part in parts(text, &good) {
        let piece = &text[part.at.clone()];
        if !part.words {
            if good.contains(&part.at) {
                moved.push((part.at.clone(), out.text.len()..out.text.len() + piece.len()));
            }
            out.text.push_str(piece);
            continue;
        }
        let core = piece.trim();
        let lead = piece.len() - piece.trim_start().len();
        // After a mention or an emoji the words often go on with a comma.
        let comma = core.len() - core.trim_start_matches([',', '.', ';', ':', '!', '?', ')', '-', '–', '—', ' ']).len();
        let (before, core) = (&piece[..lead + comma], &core[comma..]);
        out.text.push_str(before);
        let (open, core, close) = peel(core);
        out.text.push_str(open);
        for (sentence, s) in sentences(core) {
            if !sentence || !s.chars().any(char::is_alphabetic) {
                out.text.push_str(s);
                continue;
            }
            let plain = without_marks(s);
            let (hidden, stands) = hide(&plain);
            let mut done = show(&run(&hidden)?, &stands);
            if done.is_none() {
                done = Some(run(&plain)?);
            }
            let mut done = spelled(done.unwrap_or_default().trim().to_string(), to);
            if done.is_empty() {
                // Nothing came back: better the original than a hole.
                done = plain.clone();
            }
            // Words after a mention or a link go on with the sentence; the engine took them for its
            // beginning. German nouns keep their capital.
            let goes_on = !matches!(out.text.trim_end_matches(' ').chars().next_back(), None | Some('\n' | '\r' | '.' | '!' | '?' | '…'));
            if goes_on && to != "de" && plain.starts_with(char::is_lowercase) {
                let mut c = done.chars();
                if let (Some(a), Some(b)) = (c.next(), c.next()) {
                    if a.is_uppercase() && b.is_lowercase() {
                        done = a.to_lowercase().chain(done.chars().skip(1)).collect();
                    }
                }
            }
            out.numbers_differ |= numbers(&done) != numbers(&plain);
            // Sentences that had no space between them in the original need one now.
            let glued = out.text.ends_with(['.', '!', '?']) && !done.starts_with(unspaced) && !out.text.is_empty();
            if glued {
                out.text.push(' ');
            }
            out.text.push_str(&done);
        }
        out.text.push_str(close);
        out.text.push_str(&piece[lead + piece.trim().len()..]);
    }
    out.mentions = mentions.iter().map(|m| moved.iter().find(|(from, _)| from == m).map_or(0..0, |(_, to)| to.clone())).collect();
    Ok(out)
}

/// A place counted in UTF-16 units, as the app counts them, in bytes. None when it is not between
/// two characters.
pub fn from_utf16(text: &str, at: usize) -> Option<usize> {
    let mut n = 0;
    for (i, c) in text.char_indices() {
        if n >= at {
            return (n == at).then_some(i);
        }
        n += c.len_utf16();
    }
    (n == at).then_some(text.len())
}

pub fn to_utf16(text: &str, at: usize) -> usize {
    text[..at].encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;

    /// An engine that writes everything in capitals and says what it was given.
    fn with(text: &str, mentions: &[Range<usize>], to: &str, f: impl Fn(&str) -> String) -> (Translated, Vec<String>) {
        let mut seen = Vec::new();
        let t = translate(text, mentions, to, |s| {
            seen.push(s.to_string());
            Ok::<_, Infallible>(f(s))
        });
        (t.unwrap(), seen)
    }

    fn upper(text: &str) -> (Translated, Vec<String>) {
        with(text, &[], "ro", |s| s.to_uppercase())
    }

    #[test]
    fn links_mentions_emoji_and_code_never_reach_the_engine() {
        let (t, seen) = upper("Look here: https://a.example/x?y=1, it is @ana_b 👍🏽 and `let a = 1;`\n\n- first #tag\nmail me@a.example or a.example/b.");
        assert_eq!(t.text, "LOOK HERE: https://a.example/x?y=1, IT IS @ana_b 👍🏽 AND `let a = 1;`\n\n- FIRST #tag\nMAIL me@a.example OR a.example/b.");
        assert_eq!(seen, ["Look here:", "it is", "and", "first", "mail", "or"]);
        assert!(!t.numbers_differ);
    }

    #[test]
    fn a_message_without_words_comes_back_as_it_is() {
        for text in ["👍👍", "https://a.example", "12:30", "...", "", " \n ", "```let x;\nlet y;```", "@ana"] {
            let (t, seen) = upper(text);
            assert_eq!((t.text.as_str(), seen.len()), (text, 0));
        }
    }

    #[test]
    fn lines_and_spaces_stay() {
        assert_eq!(upper("  one. two!  three\r\n\r\n\tfour \n").0.text, "  ONE. TWO!  THREE\r\n\r\n\tFOUR \n");
        assert_eq!(upper("1. milk\n2. bread\n> said").0.text, "1. MILK\n2. BREAD\n> SAID");
    }

    #[test]
    fn hidden_text_stays_hidden_and_marks_stay_around_whole_lines() {
        let (t, seen) = upper("the end: ||he dies|| sorry");
        assert_eq!(t.text, "THE END: ||HE DIES|| SORRY");
        assert_eq!(seen, ["the end:", "he dies", "sorry"]);
        assert_eq!(upper("*very important*").0.text, "*VERY IMPORTANT*");
        assert_eq!(upper("a *very* big snake_case_name").0.text, "A VERY BIG SNAKE_CASE_NAME");
        assert_eq!(upper("2 * 3 * 4 is it").0.text, "2 * 3 * 4 IS IT");
    }

    #[test]
    fn mentions_are_found_again_where_they_moved() {
        let text = "Salut Ana Pop, vii cu Ion?";
        let at = |s: &str| text.find(s).unwrap()..text.find(s).unwrap() + s.len();
        let (t, seen) = with(text, &[at("Ion"), at("Ana Pop")], "en", |s| format!("<{s}>"));
        assert_eq!(t.text, "<Salut> Ana Pop, <vii cu> Ion?");
        assert_eq!(seen, ["Salut", "vii cu"]);
        let names: Vec<&str> = t.mentions.iter().map(|m| &t.text[m.clone()]).collect();
        assert_eq!(names, ["Ion", "Ana Pop"]);
        // Ranges that make no sense are ignored.
        let (t, _) = with("ăab", &[1..2, 5..9, 0..0], "en", |s| s.into());
        assert_eq!((t.text.as_str(), t.mentions), ("ăab", vec![0..0, 0..0, 0..0]));
    }

    #[test]
    fn long_numbers_are_replaced_and_put_back() {
        let (t, seen) = with("Costă 1.250,50 lei, vino în 01.12.2026 până la 18:30, etaj 3", &[], "en", |s| s.replace("Costă", "It costs"));
        assert_eq!(seen, ["Costă 47 lei, vino în 58 până la 63, etaj 3"]);
        assert_eq!(t.text, "It costs 1.250,50 lei, vino în 01.12.2026 până la 18:30, etaj 3");
        assert!(!t.numbers_differ);
        assert_eq!(hide("1 250 000 lei").1[0].1, "1 250 000");
        // A number of the message is never taken for a stand-in.
        assert_eq!(hide("47 de lei din 1000").0, "47 de lei din 58");
    }

    #[test]
    fn phone_numbers_and_codes_stay_out() {
        let (t, seen) = upper("call 0721 123 456, or +40 (721) 123-456 today; code RO49AAAA1B31007593840000, order 12345678. at 01.12.2026 or 09:30");
        assert_eq!(t.text, "CALL 0721 123 456, OR +40 (721) 123-456 TODAY; CODE RO49AAAA1B31007593840000, ORDER 12345678. AT 01.12.2026 OR 09:30");
        assert_eq!(seen, ["call", "or", "today; code", "order", "at 47 or 58"]);
        for text in ["COVID19", "MP3", "the G20 in 2026", "0.5 l"] {
            assert_eq!(number_or_code(text), 0, "{text}");
        }
    }

    #[test]
    fn a_stand_in_that_got_lost_means_the_real_number_is_tried() {
        let (t, seen) = with("Anul 1989", &[], "en", |s| if s.contains("1989") { "The year 1989".into() } else { "The year".into() });
        assert_eq!((t.text.as_str(), seen.len(), t.numbers_differ), ("The year 1989", 2, false));
        // Twice is as bad as never.
        assert_eq!(show("47 and 47", &[("47", "1000".into())]), None);
        assert_eq!(show("1470", &[("47", "1000".into())]), None);
    }

    #[test]
    fn changed_numbers_are_told() {
        assert!(with("la ora 5", &[], "en", |_| "at 6 o'clock".into()).0.numbers_differ);
        assert!(with("la ora 5", &[], "en", |_| "at five".into()).0.numbers_differ);
        assert!(!with("la 09:30", &[], "en", |s| s.replace("la", "at")).0.numbers_differ);
        assert_eq!(numbers("٥ ۵ ५ 05"), ["5", "5", "5", "5"]);
    }

    #[test]
    fn romanian_gets_its_commas_and_serbian_its_latin_letters() {
        assert_eq!(with("x", &[], "ro", |_| "Şi ţara, ŢARA".into()).0.text, "Și țara, ȚARA");
        assert_eq!(with("x", &[], "tr", |_| "Şimdi".into()).0.text, "Şimdi");
        assert_eq!(with("x", &[], "sr-Latn", |_| "Њега љубим, Џон".into()).0.text, "Njega ljubim, Džon");
    }

    #[test]
    fn sentences_are_translated_one_by_one() {
        assert_eq!(upper("one. two? v1.5 is out! three").1, ["one.", "two?", "v1.5 is out!", "three"]);
        let (t, seen) = with("行きます。でも遅れます！", &[], "en", |s| if s.starts_with('行') { "I'm going.".into() } else { "But late!".into() });
        assert_eq!((t.text.as_str(), seen.len()), ("I'm going. But late!", 2));
    }

    #[test]
    fn what_goes_on_after_a_mention_stays_small() {
        let capital = |s: &str| s[..1].to_uppercase() + &s[1..];
        assert_eq!(with("hi @ana, see me at www.a.example or call. bye", &[], "ro", capital).0.text, "Hi @ana, see me at www.a.example or call. Bye");
        assert_eq!(with("hi @ana i am", &[], "en", |s| s.replace("i am", "I am")).0.text, "hi @ana I am");
    }

    #[test]
    fn an_empty_answer_leaves_the_original() {
        assert_eq!(with("hm hm", &[], "en", |_| " ".into()).0.text, "hm hm");
    }

    #[test]
    fn an_error_stops_everything() {
        let mut n = 0;
        let r = translate("a. b. c.", &[], "en", |_| {
            n += 1;
            Err::<String, _>("cancelled")
        });
        assert_eq!((r.unwrap_err(), n), ("cancelled", 1));
    }

    #[test]
    fn words_leave_out_what_has_no_language() {
        assert_eq!(words("Salut @ana 👍 vezi https://a.example 12 *acum*", &[]), "Salut vezi acum");
        assert_eq!(count("Salut vezi acum"), 3);
        assert_eq!(count("今天天气很好"), 3);
        assert_eq!(count(&words("👍 https://a.example", &[])), 0);
    }

    #[test]
    fn places_in_utf16() {
        let t = "a👍ăb";
        assert_eq!([0, 1, 3, 4, 5].map(|n| from_utf16(t, n)), [Some(0), Some(1), Some(5), Some(7), Some(8)]);
        assert_eq!((from_utf16(t, 2), from_utf16(t, 6)), (None, None));
        assert_eq!(to_utf16(t, 7), 4);
    }

    #[test]
    fn anything_may_be_a_message() {
        for text in ["||", "`", "```", "``````", "**", "* ", "@", "#", "1.", "\u{200D}", "a||b", "||||", "_ _", "🇷🇴x🇷🇴", "´`´`", "+", "1,", "a\u{0301}*b*", "http://", "x@y.", "/"] {
            upper(text);
            words(text, std::slice::from_ref(&(0..1)));
        }
    }
}
