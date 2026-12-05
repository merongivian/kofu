//! Furigana for subtitle lines.
//!
//! Lines are split into words with lindera and the MeCab IPADIC dictionary
//! (the same pairing kuromoji and Furigana Maker use), which gives each word
//! its reading in context. A word's reading is then spread over its kanji
//! with the kana it is written with as anchors (食べさせ + タベサセ → 食=た),
//! falling back to the whole reading over the whole word.
//!
//! The compiled dictionary ships zstd-compressed (~8.5 MB instead of 45 MB)
//! and is unpacked into the data folder the first time it's needed.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use lindera::dictionary::load_dictionary;
use lindera::mode::Mode;
use lindera::segmenter::Segmenter;
use serde::Serialize;

/// lindera 7.3's compiled form of mecab-ipadic-2.7.0 (see its NOTICE.txt).
const DICTIONARY: &[u8] = include_bytes!("../assets/lindera-ipadic.tar.zst");
/// Bumped with the dictionary so an old unpacked copy isn't reused.
const DICTIONARY_DIR: &str = "furigana-ipadic-7.3.0";
/// IPADIC fields: conjugated form, dictionary form, reading (katakana).
const FORM_FIELD: usize = 5;
const BASE_FIELD: usize = 6;
const READING_FIELD: usize = 7;

/// Readings IPADIC gets wrong because it reads these character by character.
const WORD_READINGS: &[(&str, &str)] = &[
    ("一人", "ひとり"),
    ("二人", "ふたり"),
    ("二十歳", "はたち"),
    ("一日中", "いちにちじゅう"),
    ("二日", "ふつか"),
    ("三日", "みっか"),
    ("四日", "よっか"),
    ("五日", "いつか"),
    ("六日", "むいか"),
    ("七日", "なのか"),
    ("八日", "ようか"),
    ("九日", "ここのか"),
    ("十日", "とおか"),
    ("二十日", "はつか"),
];

/// Readings of one conjugated form IPADIC picks the rarer verb for:
/// 行って is いって (go) far more often than おこなって (carry out) in speech.
const FORM_READINGS: &[(&str, &str, &str)] = &[("行っ", "オコナッ", "いっ")];

/// A piece of a line: text, and its reading when it has kanji.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Part {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading: Option<String>,
}

pub struct Furigana {
    segmenter: Segmenter,
}

impl Furigana {
    /// Load the dictionary, unpacking it into `data_dir` on first use.
    pub fn open(data_dir: &Path) -> Result<Self> {
        let dir = data_dir.join(DICTIONARY_DIR);
        if !dir.join("metadata.json").exists() {
            unpack(data_dir, &dir)?;
        }
        let dictionary = load_dictionary(&dir.to_string_lossy()).context("loading the furigana dictionary")?;
        Ok(Self { segmenter: Segmenter::new(Mode::Normal, dictionary, None) })
    }

    /// `line` split into words: text, reading (hiragana, with the fixes
    /// above), dictionary form and part of speech. Whatever lindera skips
    /// (spaces) comes back as a token of its own, so the texts always join
    /// back into `line`. The base of the player's furigana and of study cards.
    pub fn tokens(&self, line: &str) -> Vec<Token> {
        let Ok(raw) = self.segmenter.segment(Cow::Borrowed(line)) else {
            return vec![Token::gap(line)];
        };
        let mut words: Vec<Token> = Vec::new();
        let mut cursor = 0;
        for mut token in raw {
            let (start, end) = (token.byte_start, token.byte_end);
            if start < cursor || end > line.len() || !line.is_char_boundary(start) || !line.is_char_boundary(end) {
                continue;
            }
            if start > cursor {
                words.push(Token::gap(&line[cursor..start]));
            }
            let details: Vec<String> = token.details().iter().map(|d| d.to_string()).collect();
            let field = |i: usize| details.get(i).filter(|v| *v != "*" && !v.is_empty()).cloned();
            words.push(Token {
                text: line[start..end].to_string(),
                reading: field(READING_FIELD).map(|r| to_hiragana(&r)),
                base: field(BASE_FIELD),
                pos: (0..4).map(|i| field(i).unwrap_or_default()).collect(),
                form: field(FORM_FIELD).unwrap_or_default(),
            });
            cursor = end;
        }
        if cursor < line.len() {
            words.push(Token::gap(&line[cursor..]));
        }

        let mut out: Vec<Token> = Vec::new();
        let mut i = 0;
        while i < words.len() {
            // Words IPADIC splits into characters (一/人 for ひとり).
            if let Some((len, text, reading)) = WORD_READINGS.iter().find_map(|(text, reading)| {
                (1..=3).filter(|n| i + n <= words.len()).find_map(|n| {
                    let joined: String = words[i..i + n].iter().map(|t| t.text.as_str()).collect();
                    (joined == *text).then_some((n, *text, *reading))
                })
            }) {
                out.push(Token {
                    text: text.to_string(),
                    reading: Some(reading.to_string()),
                    base: Some(text.to_string()),
                    pos: vec!["名詞".into(), "一般".into(), String::new(), String::new()],
                    form: String::new(),
                });
                i += len;
                continue;
            }
            let mut token = words[i].clone();
            i += 1;
            if let Some((_, _, fixed)) = FORM_READINGS.iter().find(|(surface, reading, _)| {
                token.text == *surface && token.reading.as_deref() == Some(&to_hiragana(reading))
            }) {
                token.reading = Some(fixed.to_string());
            }
            out.push(token);
        }
        out
    }

    /// `line` split into parts whose texts join back into `line`.
    pub fn annotate(&self, line: &str) -> Vec<Part> {
        let mut parts: Vec<Part> = Vec::new();
        for token in self.tokens(line) {
            token_parts(&token).into_iter().for_each(|part| push(&mut parts, part));
        }
        // Never change what is shown: if lindera dropped or altered anything,
        // show the line as it is.
        let joined: String = parts.iter().map(|p| p.text.as_str()).collect();
        if joined != line {
            return vec![plain(line)];
        }
        parts
    }
}

/// One word of a line, as `Furigana::tokens` gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub text: String,
    /// Reading in hiragana (with the reading fixes); None for text the
    /// dictionary has no reading for (spaces, symbols, unknown words).
    pub reading: Option<String>,
    /// Dictionary form (飾ら → 飾る).
    pub base: Option<String>,
    /// IPADIC part of speech, broad to narrow (名詞, 一般, …); empty for gaps.
    pub pos: Vec<String>,
    /// Conjugated form (連用形, 仮定形…), empty when it doesn't conjugate.
    pub form: String,
}

impl Token {
    fn gap(text: &str) -> Self {
        Token { text: text.to_string(), reading: None, base: None, pos: Vec::new(), form: String::new() }
    }
}

/// Furigana parts of one token: readings over its kanji, kana as written.
pub fn token_parts(token: &Token) -> Vec<Part> {
    if !token.text.chars().any(needs_reading) {
        return vec![plain(&token.text)];
    }
    match &token.reading {
        Some(reading) => align(&token.text, reading)
            .unwrap_or_else(|| vec![Part { text: token.text.clone(), reading: Some(reading.clone()) }]),
        None => vec![plain(&token.text)],
    }
}

/// Readings for kanji the furigana dictionary didn't know (rare terms,
/// some names), looked up word by word with `reading_of` (e.g. the user's
/// installed dictionaries). Kanji it can't find stay without furigana.
pub fn fill_unknown(parts: Vec<Part>, reading_of: impl Fn(&str) -> Option<String>) -> Vec<Part> {
    let mut out = Vec::new();
    for part in parts {
        if part.reading.is_some() || !part.text.chars().any(is_kanji) {
            push(&mut out, part);
            continue;
        }
        let mut runs: Vec<(String, bool)> = Vec::new();
        for c in part.text.chars() {
            let kanji = is_kanji(c);
            match runs.last_mut() {
                Some((text, k)) if *k == kanji => text.push(c),
                _ => runs.push((c.to_string(), kanji)),
            }
        }
        for (text, kanji) in runs {
            let reading = if kanji { reading_of(&text).map(|r| to_hiragana(&r)) } else { None };
            push(&mut out, Part { text, reading });
        }
    }
    out
}

pub(crate) fn plain(text: &str) -> Part {
    Part { text: text.to_string(), reading: None }
}

/// Append, merging neighbouring plain text.
pub(crate) fn push(parts: &mut Vec<Part>, part: Part) {
    if part.reading.is_none() {
        if let Some(last) = parts.last_mut().filter(|p| p.reading.is_none()) {
            last.text.push_str(&part.text);
            return;
        }
    }
    parts.push(part);
}

fn unpack(data_dir: &Path, dir: &PathBuf) -> Result<()> {
    // A staging folder of its own, so two unpacks at once can't collide;
    // whichever finishes first wins and the other one's copy is dropped.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let staging = data_dir.join(format!("{DICTIONARY_DIR}.partial-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&staging)?;
    let result = (|| {
        let decoder = zstd::stream::read::Decoder::new(DICTIONARY)?;
        tar::Archive::new(decoder).unpack(&staging).context("unpacking the furigana dictionary")?;
        if !dir.join("metadata.json").exists() {
            let _ = std::fs::remove_dir_all(dir);
            if let Err(err) = std::fs::rename(staging.join("lindera-ipadic"), dir) {
                if !dir.join("metadata.json").exists() {
                    return Err(err.into());
                }
            }
        }
        anyhow::Ok(())
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result
}

pub(crate) fn is_kanji(c: char) -> bool {
    matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F)
        || matches!(c, '々' | 'ヶ' | '〆')
}

/// Characters that get a reading: kanji, and digits read together with them (４月).
fn needs_reading(c: char) -> bool {
    is_kanji(c)
}

fn reading_run(c: char) -> bool {
    is_kanji(c) || c.is_ascii_digit() || ('０'..='９').contains(&c)
}

pub(crate) fn to_hiragana(text: &str) -> String {
    text.chars()
        .map(|c| match c as u32 {
            0x30A1..=0x30F6 => char::from_u32(c as u32 - 0x60).unwrap_or(c),
            _ => c,
        })
        .collect()
}

/// Spread `reading` (hiragana) over the kanji of `surface`, using the kana
/// it's written with as anchors. None when they don't line up.
pub(crate) fn align(surface: &str, reading: &str) -> Option<Vec<Part>> {
    let mut runs: Vec<(String, bool)> = Vec::new();
    for c in surface.chars() {
        let kanji = reading_run(c);
        match runs.last_mut() {
            Some((text, k)) if *k == kanji => text.push(c),
            _ => runs.push((c.to_string(), kanji)),
        }
    }
    let reading: Vec<char> = reading.chars().collect();

    fn go(runs: &[(String, bool)], reading: &[char], out: &mut Vec<Part>) -> bool {
        let Some(((text, kanji), rest)) = runs.split_first() else { return reading.is_empty() };
        if !kanji {
            let kana: Vec<char> = to_hiragana(text).chars().collect();
            if reading.starts_with(&kana) {
                out.push(plain(text));
                if go(rest, &reading[kana.len()..], out) {
                    return true;
                }
                out.pop();
            }
            return false;
        }
        // Each kanji run reads at least one kana; try the shortest first.
        for n in 1..=reading.len() {
            out.push(Part { text: text.clone(), reading: Some(reading[..n].iter().collect()) });
            if go(rest, &reading[n..], out) {
                return true;
            }
            out.pop();
        }
        false
    }

    let mut out = Vec::new();
    go(&runs, &reading, &mut out).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(list: &[(&str, Option<&str>)]) -> Vec<Part> {
        list.iter().map(|(t, r)| Part { text: t.to_string(), reading: r.map(str::to_string) }).collect()
    }

    #[test]
    fn readings_spread_over_kanji() {
        assert_eq!(align("食べさせ", "たべさせ"), Some(parts(&[("食", Some("た")), ("べさせ", None)])));
        assert_eq!(align("友達", "ともだち"), Some(parts(&[("友達", Some("ともだち"))])));
        assert_eq!(align("気を付け", "きをつけ"), Some(parts(&[("気", Some("き")), ("を", None), ("付", Some("つ")), ("け", None)])));
        assert_eq!(align("４月", "しがつ"), Some(parts(&[("４月", Some("しがつ"))])));
        assert_eq!(align("食べ", "のむ"), None);
    }

    #[test]
    fn unknown_words_from_another_dictionary() {
        let given = parts(&[("特注の", None), ("鉗子", None), ("なんだ渥見", None)]);
        let filled = fill_unknown(given, |word| (word == "鉗子").then(|| "かんし".to_string()));
        // Found → reading; not found (特注, 渥見) → plain, merged with its neighbours.
        assert_eq!(filled, parts(&[("特注の", None), ("鉗子", Some("かんし")), ("なんだ渥見", None)]));
    }

    #[test]
    fn lines_annotated() {
        let dir = std::env::temp_dir().join("kotoba-furigana-test");
        let furigana = Furigana::open(&dir).unwrap();
        let text = |line: &str| {
            furigana
                .annotate(line)
                .iter()
                .map(|p| match &p.reading {
                    Some(r) => format!("{}({r})", p.text),
                    None => p.text.clone(),
                })
                .collect::<String>()
        };
        assert_eq!(text("今日は何をしますか？"), "今日(きょう)は何(なに)をしますか？");
        assert_eq!(text("一人で行けるの？"), "一人(ひとり)で行(い)けるの？");
        assert_eq!(text("二十歳になったら"), "二十歳(はたち)になったら");
        assert_eq!(text("３人で行って来ます"), "３人(にん)で行(い)って来(き)ます");
        assert_eq!(text("４月になった"), "４月(しがつ)になった");
        // Spaces (common in TV subtitles) keep their furigana around them.
        assert_eq!(text("本日は この記念すべき日を"), "本日(ほんじつ)は この記念(きねん)すべき日(ひ)を");
        assert_eq!(text("地震　始まる"), "地震(じしん)　始(はじ)まる");
        // Whatever lindera does, the text itself never changes.
        for line in ["(鈴木) いや　分がんね｡", "♬～(ﾃｰﾏ音楽)", "  空白  ", "ＡＢＣ123"] {
            let joined: String = furigana.annotate(line).iter().map(|p| p.text.as_str()).collect();
            assert_eq!(joined, line);
        }
    }
}
