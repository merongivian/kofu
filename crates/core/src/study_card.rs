//! Study cards for the kanji-learn app, built from mined cards.
//!
//! kanji-learn quizzes a kanji inside a sentence: it needs the sentence in
//! hiragana, the sentence split into tappable words (with dictionary form,
//! meaning and grammar notes), a translation, and one entry per kanji of the
//! quizzed word (its reading, the reading of that kanji, the compound around
//! it). Everything comes from the same analysis as the player's furigana
//! (`Furigana::tokens`), so the card reads exactly as the subtitle did.
//!
//! The output follows kanji-learn's own formats: `units` are its raw sentence
//! units (`"。"` or `[text, hira | 0, entry, "w" | "p", [notes]]`), `dictionary`
//! and `notes` the tables they point into, `entries` its `WordEntry` fields.

use serde::Serialize;
use serde_json::{json, Value};

use crate::furigana::{self, align, is_kanji, token_parts, to_hiragana, Furigana, Part, Token};

/// What a study card is built from (a mined card's fields).
pub struct Mined<'a> {
    pub text: &'a str,
    /// The mined word as the dictionary has it (食べる) and the reading the
    /// user picked for it.
    pub word: Option<&'a str>,
    pub reading: Option<&'a str>,
    pub definition: Option<&'a str>,
    /// Where the word sits in `text`, in characters (start, length), as the
    /// dictionary popup matched it.
    pub span: Option<(usize, usize)>,
    pub translation: Option<&'a str>,
}

/// A word's dictionary form, reading and meaning, for the tappable words.
#[derive(Debug, Clone)]
pub struct Gloss {
    pub lemma: String,
    pub reading: String,
    pub meaning: String,
}

/// Lookups the builder needs from the app's dictionaries.
pub trait Lookups {
    /// The entry for a word as written in the sentence (`text`, e.g. 飾られている),
    /// whose analysed dictionary form is `base` (飾る).
    fn gloss(&self, text: &str, base: Option<&str>) -> Option<Gloss>;
    /// A kanji's on and kun readings (kana; okurigana after "." or "-"),
    /// for splitting a compound's reading per kanji. None when unknown.
    fn kanji_readings(&self, kanji: char) -> Option<Vec<String>>;
    /// Reading of a word the furigana dictionary doesn't know (rare terms),
    /// as the player's furigana gets it.
    fn reading_of(&self, _word: &str) -> Option<String> {
        None
    }
    /// Every reading the word dictionaries give this written form, most
    /// likely first (corrects the analysis, as the player's furigana does).
    /// Empty without word dictionaries.
    fn readings(&self, _word: &str) -> Vec<String> {
        Vec::new()
    }
    /// How `reading` spreads over `word`'s kanji (JmdictFurigana), when known.
    fn furigana_split(&self, _word: &str, _reading: &str) -> Option<Vec<Part>> {
        None
    }
}

/// The lookups as the furigana checker's reading source.
struct Source<'a>(&'a dyn Lookups);

impl furigana::ReadingSource for Source<'_> {
    fn readings(&self, word: &str) -> Vec<String> {
        self.0.readings(word)
    }
    fn split(&self, word: &str, reading: &str) -> Option<Vec<Part>> {
        self.0.furigana_split(word, reading)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct StudyCard {
    /// The sentence the quiz shows (the subtitle, lines joined).
    pub sentence: String,
    #[serde(rename = "sentenceHiragana")]
    pub sentence_hiragana: String,
    pub translation: Option<String>,
    /// kanji-learn's raw sentence units.
    pub units: Vec<Value>,
    /// [dictionary form, reading, meaning] the units point to.
    pub dictionary: Vec<[String; 3]>,
    /// Grammar notes the units point to.
    pub notes: Vec<String>,
    /// One per kanji of the mined word.
    pub entries: Vec<KanjiEntry>,
}

/// kanji-learn's `WordEntry` for one kanji of the mined word.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KanjiEntry {
    pub kanji: String,
    /// The word as the sentence writes it (食べた, 地震).
    pub word: String,
    pub reading: String,
    /// The kanji's own reading (震 in 地震: しん). None when the compound's
    /// reading couldn't be split per kanji: kanji-learn fills it from its
    /// readings when importing.
    #[serde(rename = "kanjiReading")]
    pub kanji_reading: Option<String>,
    /// The reading of the kanji run around it, for compounds (じしん).
    #[serde(rename = "compoundReading", skip_serializing_if = "Option::is_none")]
    pub compound_reading: Option<String>,
    /// The run's kanji before and after it (地 | 震 | "").
    pub before: String,
    pub after: String,
    pub meaning: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Word,
    Particle,
    Punct,
}

#[derive(Debug, Clone)]
pub(crate) struct Unit {
    pub(crate) kind: Kind,
    pub(crate) tokens: Vec<Token>,
    /// Furigana parts, so the hiragana and per-kanji readings agree with
    /// what the player showed.
    parts: Vec<Part>,
    notes: Vec<String>,
    /// Character range in the sentence.
    pub(crate) start: usize,
    pub(crate) len: usize,
    gloss: Option<Gloss>,
}

impl Unit {
    pub(crate) fn text(&self) -> String {
        self.parts.iter().map(|p| p.text.as_str()).collect()
    }
    fn hira(&self) -> String {
        self.parts.iter().map(|p| p.reading.as_deref().unwrap_or(&p.text)).collect()
    }
}

/// Build the study card for a mined line.
pub fn build(mined: &Mined, analyzer: &Furigana, lookups: &dyn Lookups) -> StudyCard {
    // One sentence: subtitle lines joined (spans shift by the removed breaks).
    let sentence: String = mined.text.chars().filter(|c| *c != '\n').collect();
    let span = mined.span.map(|(start, len)| {
        let breaks = mined.text.chars().take(start).filter(|c| *c == '\n').count();
        (start - breaks, len)
    });
    // A span only counts while it still holds the word (the text can be
    // edited after mining); else the word is looked for.
    let span = span.filter(|(start, len)| {
        let at: String = sentence.chars().skip(*start).take(*len).collect();
        !at.is_empty() && mined.word.is_none_or(|word| at.chars().any(|c| word.contains(c)))
    });

    // Readings checked against the installed dictionaries, as in the player
    // (今日中 → きょうじゅう); the analysis alone without them.
    let mut units = group(furigana::checked(analyzer.tokens(&sentence), &Source(lookups)));
    // Same fallback as the player's furigana: unknown words read from the
    // installed dictionaries.
    for unit in units.iter_mut() {
        let parts = std::mem::take(&mut unit.parts);
        unit.parts = furigana::fill_unknown(parts, |word| lookups.reading_of(word));
    }
    let target = span
        .or_else(|| mined.word.and_then(|word| find_word(&sentence, word)))
        .and_then(|(start, len)| merge_span(&mut units, start, len));

    for (index, unit) in units.iter_mut().enumerate() {
        if unit.kind == Kind::Punct {
            continue;
        }
        if Some(index) == target {
            // The mined word: the reading and meaning the user picked.
            if let (Some(word), Some(reading)) = (mined.word, mined.reading) {
                apply_reading(unit, word, reading);
                unit.gloss = Some(Gloss {
                    lemma: word.to_string(),
                    reading: reading.to_string(),
                    meaning: mined.definition.unwrap_or_default().to_string(),
                });
                continue;
            }
        }
        let base = unit.tokens.iter().find(|t| !t.pos.is_empty()).and_then(|t| t.base.clone());
        unit.gloss = lookups.gloss(&unit.text(), base.as_deref());
    }

    let sentence_hiragana: String = units.iter().map(Unit::hira).collect();
    let entries = target.map(|i| kanji_entries(&units[i], mined, lookups)).unwrap_or_default();

    let mut dictionary: Vec<[String; 3]> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let raw = units
        .iter()
        .map(|unit| {
            let text = unit.text();
            if unit.kind == Kind::Punct {
                return Value::String(text);
            }
            let hira = unit.hira();
            let entry = unit.gloss.as_ref().map_or(-1, |g| {
                let row = [g.lemma.clone(), g.reading.clone(), g.meaning.clone()];
                let index = dictionary.iter().position(|e| *e == row).unwrap_or_else(|| {
                    dictionary.push(row);
                    dictionary.len() - 1
                });
                index as i64
            });
            let note_ids: Vec<usize> = unit
                .notes
                .iter()
                .map(|note| {
                    notes.iter().position(|n| n == note).unwrap_or_else(|| {
                        notes.push(note.clone());
                        notes.len() - 1
                    })
                })
                .collect();
            let kind = if unit.kind == Kind::Particle { "p" } else { "w" };
            let hira = if hira == text { json!(0) } else { json!(hira) };
            json!([text, hira, entry, kind, note_ids])
        })
        .collect();

    StudyCard {
        sentence,
        sentence_hiragana,
        translation: mined.translation.map(str::to_string).filter(|t| !t.trim().is_empty()),
        units: raw,
        dictionary,
        notes,
        entries,
    }
}

// ─── Grouping tokens into tappable words ──────────────────────────────────────

const PARTICLE_NOTES: &[(&str, &str)] = &[
    ("は", "topic marker"), ("が", "subject marker"), ("を", "object marker"),
    ("に", "to / at / in (target, time)"), ("で", "at / by / with (place, means)"), ("へ", "toward"),
    ("と", "and / with / quote"), ("の", "'s / of"), ("も", "also / too"), ("から", "from / because"),
    ("まで", "until / up to"), ("より", "than / from"), ("や", "and (among others)"),
    ("か", "question / or"), ("ね", "right? (seeking agreement)"), ("よ", "(emphasis)"),
    ("な", "don't / (emphasis)"), ("けど", "but"), ("けれど", "but"), ("のに", "even though"),
    ("ので", "because"), ("し", "and (listing reasons)"), ("ながら", "while"), ("だけ", "only"),
    ("しか", "only (with negative)"), ("ほど", "extent / about"), ("くらい", "about"), ("ぐらい", "about"),
    ("など", "and so on"), ("でも", "even"), ("って", "(quote) / topic"), ("ずつ", "each"),
    ("ばかり", "only / just"), ("こそ", "(emphasis)"), ("さえ", "even"), ("とか", "and such"),
];

/// Endings that join the word before them, by dictionary form.
const ENDING_NOTES: &[(&str, &str)] = &[
    ("た", "past"), ("だ", "is (copula)"), ("ない", "negative"), ("ぬ", "negative"), ("ん", "negative"),
    ("ます", "polite"), ("です", "polite (is)"), ("れる", "passive / potential"),
    ("られる", "passive / potential"), ("せる", "causative"), ("させる", "causative"),
    ("たい", "want to"), ("う", "volitional (let's)"), ("よう", "volitional (let's)"),
    ("まい", "will not"), ("らしい", "seems"), ("たがる", "wants to"),
    ("ちゃう", "ちゃう (てしまう): ended up / completely (often regret)"),
    ("じゃう", "じゃう (でしまう): ended up / completely (often regret)"),
];

/// Verbs after て, by dictionary form.
const AUX_VERB_NOTES: &[(&str, &str)] = &[
    ("いる", "ている: -ing / state"), ("ある", "てある: has been done"),
    ("しまう", "てしまう: ended up / completely (often regret)"), ("おく", "ておく: in advance"),
    ("みる", "てみる: try doing"), ("くる", "てくる: start to / come doing"), ("いく", "ていく: go on doing"),
    ("もらう", "てもらう: have someone do"), ("くれる", "てくれる: someone does for me"),
    ("あげる", "てあげる: do for someone"), ("くださる", "てください: please do"),
    ("いただく", "ていただく: have someone do (humble)"), ("おる", "ておる: -ing (humble)"),
    ("みせる", "てみせる: show (doing it) / do it to prove"),
    ("やる", "てやる: do for someone (below) / do it (resolve)"),
];

/// An ending's note by its form, where it says something else than its word.
const FORM_NOTES: &[(&str, &str, &str)] = &[
    ("だ", "仮定形", "なら: if (it is) / as for"),
    ("だ", "体言接続", "な: (describes the noun after it)"),
    ("た", "仮定形", "たら: if / when"),
    ("ない", "仮定形", "なければ: if not"),
];

/// Verb endings IPADIC calls particles, part of the verb's form.
const CONJ_ENDINGS: &[(&str, &str)] = &[
    ("ば", "ば: if"), ("たり", "たり: doing things like … (listing actions)"),
    ("だり", "だり: doing things like … (listing actions)"), ("ちゃ", "ちゃ: = ては"), ("じゃ", "じゃ: = では"),
];
const TE_NOTE: &str = "て-form: and / and then";

fn lookup(table: &[(&str, &'static str)], key: &str) -> Option<String> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| v.to_string())
}

fn is_punct(token: &Token) -> bool {
    token.pos.is_empty() || token.pos[0] == "記号" || token.text.trim().is_empty()
}

/// Does `token` belong to the word before it (an ending, a counter, an
/// auxiliary verb after て)? `prev` is the token before it.
fn attaches(token: &Token, prev: &Token) -> bool {
    let (p0, p1) = (token.pos[0].as_str(), token.pos.get(1).map(String::as_str).unwrap_or(""));
    match p0 {
        "助動詞" => true,
        "動詞" | "形容詞" => p1 == "非自立" || p1 == "接尾",
        "助詞" => {
            p1 == "接続助詞" && (["て", "で"].contains(&token.text.as_str()) || lookup(CONJ_ENDINGS, &token.text).is_some())
                && matches!(prev.pos.first().map(String::as_str), Some("動詞" | "形容詞" | "助動詞"))
        }
        // 3人, 田中さん, 二十 (IPADIC splits numbers digit by digit)
        "名詞" => p1 == "接尾" || (p1 == "数" && prev.pos.get(1).map(String::as_str) == Some("数")),
        _ => false,
    }
}

/// The grammar note an attached token adds to its word.
fn note_of(token: &Token, prev: &Token, next: Option<&Token>) -> Option<String> {
    let base = token.base.as_deref().unwrap_or(&token.text);
    match token.pos[0].as_str() {
        "助動詞" => FORM_NOTES
            .iter()
            .find(|(word, form, _)| base == *word && token.form.starts_with(form))
            .map(|(_, _, note)| note.to_string())
            .or_else(|| lookup(ENDING_NOTES, base)),
        "助詞" if ["て", "で"].contains(&token.text.as_str()) => {
            // て followed by いる/しまう…: that verb carries the note.
            let aux_follows = next.is_some_and(|n| n.pos.first().map(String::as_str) == Some("動詞") && attaches(n, token));
            (!aux_follows).then(|| TE_NOTE.to_string())
        }
        "助詞" => lookup(CONJ_ENDINGS, &token.text),
        "動詞" if ["て", "で"].contains(&prev.text.as_str()) => lookup(AUX_VERB_NOTES, base),
        "動詞" => lookup(ENDING_NOTES, base),
        "形容詞" if base == "ない" => Some("ない: not".into()),
        _ => None,
    }
}

pub(crate) fn group(tokens: Vec<Token>) -> Vec<Unit> {
    let mut units: Vec<Unit> = Vec::new();
    let mut offset = 0;
    for (i, token) in tokens.iter().enumerate() {
        let len = token.text.chars().count();
        let parts = token_parts(token);
        let kind = if is_punct(token) {
            Kind::Punct
        } else if token.pos[0] == "助詞" {
            Kind::Particle
        } else {
            Kind::Word
        };
        let prev = i.checked_sub(1).map(|p| &tokens[p]);
        let joins = match (units.last(), prev) {
            (Some(last), Some(prev)) if !is_punct(token) && !is_punct(prev) => {
                // A prefix (お, ご, 大) takes the word after it.
                prev.pos[0] == "接頭詞" || (last.kind == Kind::Word && attaches(token, prev))
            }
            _ => false,
        };
        if joins {
            let note = note_of(token, prev.unwrap_or(token), tokens.get(i + 1));
            let last = units.last_mut().expect("joins needs a unit");
            last.kind = Kind::Word;
            last.tokens.push(token.clone());
            parts.into_iter().for_each(|part| furigana::push(&mut last.parts, part));
            last.notes.extend(note);
            last.len += len;
        } else {
            let notes = match kind {
                Kind::Particle => lookup(PARTICLE_NOTES, &token.text).into_iter().collect(),
                _ => Vec::new(),
            };
            units.push(Unit { kind, tokens: vec![token.clone()], parts, notes, start: offset, len, gloss: None });
        }
        offset += len;
    }
    units
}

// ─── The mined word ───────────────────────────────────────────────────────────

/// Where `word` (dictionary form) sits in the sentence when no span was
/// recorded: the word itself, else its kanji stem (食べ of 食べる in 食べた).
fn find_word(sentence: &str, word: &str) -> Option<(usize, usize)> {
    let stem = word.trim_end_matches(|c: char| !is_kanji(c));
    [word, stem].into_iter().filter(|w| !w.is_empty()).find_map(|w| {
        let byte = sentence.find(w)?;
        Some((sentence[..byte].chars().count(), w.chars().count()))
    })
}

/// Merge the units covering `start..start+len` into one word; its index.
fn merge_span(units: &mut Vec<Unit>, start: usize, len: usize) -> Option<usize> {
    let end = start + len.max(1);
    let first = units.iter().position(|u| u.start + u.len > start)?;
    let last = units.iter().rposition(|u| u.start < end)?;
    if last < first {
        return None;
    }
    let mut merged = units[first].clone();
    merged.kind = Kind::Word;
    for unit in units.drain(first + 1..=last) {
        merged.tokens.extend(unit.tokens);
        unit.parts.into_iter().for_each(|part| furigana::push(&mut merged.parts, part));
        merged.notes.extend(unit.notes);
        merged.len += unit.len;
    }
    units[first] = merged;
    Some(first)
}

/// Use the reading the user picked (今日: こんにち, not きょう): the readings
/// of its kanji runs replace the analysed ones in the unit.
fn apply_reading(unit: &mut Unit, word: &str, reading: &str) {
    let Some(chosen) = align(word, &to_hiragana(reading)) else { return };
    // Work by kanji run, however the analysis cut it (絞扼 can come as 絞 | 扼
    // when the word is unknown to it): each run takes the chosen reading if
    // the word has that run, else keeps what the analysis read for it.
    let text = unit.text();
    let mut owner: Vec<usize> = Vec::new(); // char → index of the part it's in
    for (i, part) in unit.parts.iter().enumerate() {
        owner.extend(std::iter::repeat(i).take(part.text.chars().count()));
    }
    let chars: Vec<char> = text.chars().collect();
    let mut parts: Vec<Part> = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let kanji = |c: char| is_kanji(c) || c.is_ascii_digit() || ('０'..='９').contains(&c);
        let run_end = (at..chars.len()).find(|&i| kanji(chars[i]) != kanji(chars[at])).unwrap_or(chars.len());
        let run: String = chars[at..run_end].iter().collect();
        if !kanji(chars[at]) {
            furigana::push(&mut parts, furigana::plain(&run));
            at = run_end;
            continue;
        }
        let picked = chosen.iter().find(|c| c.reading.is_some() && c.text == run).and_then(|c| c.reading.clone());
        // The analysis' reading for the run: its parts' readings, when the
        // run is made only of parts that have one.
        let mut ids: Vec<usize> = owner[at..run_end].to_vec();
        ids.dedup();
        let analysed = ids
            .iter()
            .map(|&i| {
                let part = &unit.parts[i];
                part.reading.clone().filter(|_| part.text.chars().all(kanji))
            })
            .collect::<Option<String>>();
        furigana::push(&mut parts, Part { text: run, reading: picked.or(analysed) });
        at = run_end;
    }
    unit.parts = parts;
}

fn kanji_entries(unit: &Unit, mined: &Mined, lookups: &dyn Lookups) -> Vec<KanjiEntry> {
    let word = unit.text();
    let reading = unit.hira();
    let mut entries = Vec::new();
    for part in &unit.parts {
        let Some(run_reading) = &part.reading else { continue };
        let run: Vec<char> = part.text.chars().collect();
        let split = if run.len() > 1 { per_kanji(&run, run_reading, lookups) } else { None };
        for (i, c) in run.iter().enumerate() {
            if !is_kanji(*c) || *c == '々' || entries.iter().any(|e: &KanjiEntry| e.kanji == c.to_string()) {
                continue;
            }
            let (kanji_reading, compound_reading) = if run.len() == 1 {
                (Some(run_reading.clone()), None)
            } else {
                (split.as_ref().and_then(|s| s[i].clone()), Some(run_reading.clone()))
            };
            entries.push(KanjiEntry {
                kanji: c.to_string(),
                word: word.clone(),
                reading: reading.clone(),
                kanji_reading,
                compound_reading,
                before: run[..i].iter().collect(),
                after: run[i + 1..].iter().collect(),
                meaning: mined.definition.map(str::to_string).filter(|d| !d.is_empty()),
            });
        }
    }
    entries
}

// ─── Splitting a compound's reading per kanji ─────────────────────────────────

/// A kanji's possible sounds in a compound: its readings (okurigana cut
/// off), voiced (し → じ, rendaku) and with a final つ/く/ち/き as っ.
fn sounds(readings: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for reading in readings {
        let stem: String = to_hiragana(reading.trim_start_matches('-'))
            .split(['.', '-'])
            .next()
            .unwrap_or_default()
            .to_string();
        if stem.is_empty() {
            continue;
        }
        let mut forms = vec![stem.clone()];
        if let Some(first) = stem.chars().next() {
            for voiced in voice(first) {
                forms.push(std::iter::once(voiced).chain(stem.chars().skip(1)).collect());
            }
        }
        for form in forms.clone() {
            if form.chars().count() > 1 && form.ends_with(['つ', 'く', 'ち', 'き']) {
                let mut short: String = form.chars().take(form.chars().count() - 1).collect();
                short.push('っ');
                forms.push(short);
            }
        }
        out.extend(forms);
    }
    out.sort();
    out.dedup();
    out
}

fn voice(c: char) -> Vec<char> {
    let pairs = "かがきぎくぐけげこごさざしじすずせぜそぞただちぢつづてでとどはばひびふぶへべほぼ";
    let chars: Vec<char> = pairs.chars().collect();
    let mut out: Vec<char> = chars.chunks(2).filter(|p| p[0] == c).map(|p| p[1]).collect();
    // h-row: also p (はっぴょう)
    if let Some(i) = "はひふへほ".chars().position(|h| h == c) {
        out.push("ぱぴぷぺぽ".chars().nth(i).unwrap_or(c));
    }
    out
}

/// Each kanji's share of a compound's reading: JmdictFurigana's split when
/// installed (None for kanji read together, 今日 きょう), else worked out
/// from the kanji dictionary's readings, else unknown.
fn per_kanji(run: &[char], reading: &str, lookups: &dyn Lookups) -> Option<Vec<Option<String>>> {
    let text: String = run.iter().collect();
    let from_furigana = lookups
        .furigana_split(&text, reading)
        .filter(|parts| parts.iter().map(|p| p.text.as_str()).collect::<String>() == text)
        .map(|parts| {
            parts
                .iter()
                .flat_map(|part| {
                    let single = part.text.chars().count() == 1;
                    let share = if single { part.reading.clone().or_else(|| Some(to_hiragana(&part.text))) } else { None };
                    std::iter::repeat(share).take(part.text.chars().count())
                })
                .collect::<Vec<_>>()
        });
    from_furigana.or_else(|| split_reading(run, reading, lookups).map(|split| split.into_iter().map(Some).collect()))
}

/// `reading` split over the kanji of `run`, when its kanji's readings explain
/// it exactly (地震 じしん → じ | しん). None for special readings (今日).
fn split_reading(run: &[char], reading: &str, lookups: &dyn Lookups) -> Option<Vec<String>> {
    let options: Vec<Vec<String>> = run
        .iter()
        .map(|c| if is_kanji(*c) && *c != '々' { lookups.kanji_readings(*c).map(|r| sounds(&r)) } else { None })
        .collect::<Option<_>>()?;
    fn go(options: &[Vec<String>], reading: &str, out: &mut Vec<String>) -> bool {
        let Some((first, rest)) = options.split_first() else { return reading.is_empty() };
        for sound in first {
            if let Some(remaining) = reading.strip_prefix(sound.as_str()) {
                out.push(sound.clone());
                if go(rest, remaining, out) {
                    return true;
                }
                out.pop();
            }
        }
        false
    }
    let mut out = Vec::new();
    go(&options, reading, &mut out).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Fake(HashMap<char, Vec<String>>);
    impl Lookups for Fake {
        fn gloss(&self, text: &str, base: Option<&str>) -> Option<Gloss> {
            Some(Gloss { lemma: base.unwrap_or(text).to_string(), reading: String::new(), meaning: format!("<{text}>") })
        }
        fn kanji_readings(&self, kanji: char) -> Option<Vec<String>> {
            self.0.get(&kanji).cloned()
        }
    }

    fn fake() -> Fake {
        let mut map = HashMap::new();
        map.insert('地', vec!["チ".into(), "ジ".into(), "つち".into()]);
        map.insert('震', vec!["シン".into(), "ふる.える".into()]);
        map.insert('日', vec!["ニチ".into(), "ジツ".into(), "ひ".into(), "か".into()]);
        map.insert('記', vec!["キ".into(), "しる.す".into()]);
        Fake(map)
    }

    fn analyzer() -> &'static Furigana {
        static ANALYZER: std::sync::OnceLock<Furigana> = std::sync::OnceLock::new();
        ANALYZER.get_or_init(|| Furigana::open(&std::env::temp_dir().join("kotoba-study-card-test")).unwrap())
    }

    fn mined<'a>(text: &'a str, word: &'a str, reading: &'a str, span: Option<(usize, usize)>) -> Mined<'a> {
        Mined { text, word: Some(word), reading: Some(reading), definition: Some("def"), span, translation: Some("t") }
    }

    /// The units' hiragana always joins into the hiragana sentence (kanji-learn checks this).
    fn units_fit(card: &StudyCard) -> bool {
        let joined: String = card
            .units
            .iter()
            .map(|u| match u {
                Value::String(s) => s.clone(),
                Value::Array(a) => match &a[1] {
                    Value::String(h) => h.clone(),
                    _ => a[0].as_str().unwrap_or_default().to_string(),
                },
                _ => String::new(),
            })
            .collect();
        joined == card.sentence_hiragana
    }

    #[test]
    fn compound_word_with_split_reading() {
        let card = build(&mined("大きな地震が来る", "地震", "じしん", Some((3, 2))), analyzer(), &fake());
        assert_eq!(card.sentence_hiragana, "おおきなじしんがくる");
        assert!(units_fit(&card));
        let shin = card.entries.iter().find(|e| e.kanji == "震").unwrap();
        assert_eq!(shin.word, "地震");
        assert_eq!(shin.kanji_reading.as_deref(), Some("しん"));
        assert_eq!(shin.compound_reading.as_deref(), Some("じしん"));
        assert_eq!((shin.before.as_str(), shin.after.as_str()), ("地", ""));
        let ji = card.entries.iter().find(|e| e.kanji == "地").unwrap();
        assert_eq!(ji.kanji_reading.as_deref(), Some("じ"));
    }

    /// Word dictionaries and JmdictFurigana installed (no kanji dictionary).
    struct WithWords;
    impl Lookups for WithWords {
        fn gloss(&self, _text: &str, _base: Option<&str>) -> Option<Gloss> {
            None
        }
        fn kanji_readings(&self, _kanji: char) -> Option<Vec<String>> {
            None
        }
        fn readings(&self, word: &str) -> Vec<String> {
            match word {
                "今日中" => vec!["きょうじゅう".into()],
                "地震" => vec!["じしん".into()],
                _ => Vec::new(),
            }
        }
        fn furigana_split(&self, word: &str, reading: &str) -> Option<Vec<Part>> {
            let part = |text: &str, reading: &str| Part { text: text.into(), reading: Some(reading.into()) };
            match (word, reading) {
                ("地震", "じしん") => Some(vec![part("地", "じ"), part("震", "しん")]),
                ("今日", "きょう") => Some(vec![part("今日", "きょう")]),
                _ => None,
            }
        }
    }

    #[test]
    fn dictionaries_correct_and_split_readings() {
        // Checked reading, as in the player: 今日中 is きょうじゅう, not こんにちちゅう.
        let card = build(&mined("今日中に終わる", "終わる", "おわる", None), analyzer(), &WithWords);
        assert!(card.sentence_hiragana.starts_with("きょうじゅうに"), "{}", card.sentence_hiragana);
        assert!(units_fit(&card));
        // Kanji shares from JmdictFurigana, with no kanji dictionary.
        let card = build(&mined("大きな地震が来る", "地震", "じしん", Some((3, 2))), analyzer(), &WithWords);
        let shin = card.entries.iter().find(|e| e.kanji == "震").unwrap();
        assert_eq!(shin.kanji_reading.as_deref(), Some("しん"));
        // Read together (今日): no share per kanji.
        let card = build(&mined("今日は", "今日", "きょう", Some((0, 2))), analyzer(), &WithWords);
        assert_eq!(card.entries[0].kanji_reading, None);
    }

    #[test]
    fn no_dictionaries_at_all() {
        struct Nothing;
        impl Lookups for Nothing {
            fn gloss(&self, _text: &str, _base: Option<&str>) -> Option<Gloss> {
                None
            }
            fn kanji_readings(&self, _kanji: char) -> Option<Vec<String>> {
                None
            }
        }
        let card = build(&mined("大きな地震が来る", "地震", "じしん", Some((3, 2))), analyzer(), &Nothing);
        assert_eq!(card.sentence_hiragana, "おおきなじしんがくる");
        assert!(units_fit(&card));
        assert_eq!(card.entries.iter().find(|e| e.kanji == "震").unwrap().kanji_reading, None);
    }

    #[test]
    fn conjugated_word_without_span() {
        // Old cards have no span: the kanji stem is found (食べ of 食べる).
        let card = build(&mined("もう食べた？", "食べる", "たべる", None), analyzer(), &fake());
        let entry = &card.entries[0];
        assert_eq!((entry.kanji.as_str(), entry.word.as_str()), ("食", "食べた"));
        assert_eq!((entry.reading.as_str(), entry.kanji_reading.as_deref()), ("たべた", Some("た")));
        assert!(units_fit(&card));
    }

    #[test]
    fn chosen_reading_wins() {
        let card = build(&mined("今日は", "今日", "こんにち", Some((0, 2))), analyzer(), &fake());
        assert_eq!(card.sentence_hiragana, "こんにちは");
        // 今 and 日 have no readings here: the compound can't be split.
        assert_eq!(card.entries[0].kanji_reading, None);
        assert_eq!(card.entries[0].compound_reading.as_deref(), Some("こんにち"));
    }

    #[test]
    fn chosen_reading_covers_words_the_analysis_split() {
        // Unknown to IPADIC: it reads 絞 alone and leaves 扼 without reading.
        let card = build(&mined("腸管が絞扼されてる", "絞扼", "こうやく", Some((3, 2))), analyzer(), &fake());
        assert_eq!(card.sentence_hiragana, "ちょうかんがこうやくされてる");
        assert_eq!(card.entries[0].compound_reading.as_deref(), Some("こうやく"));
        assert!(units_fit(&card));
    }

    #[test]
    fn words_keep_their_endings() {
        let card = build(&mined("花が飾られている。", "飾る", "かざる", None), analyzer(), &fake());
        let words: Vec<&str> = card
            .units
            .iter()
            .map(|u| match u {
                Value::String(s) => s.as_str(),
                Value::Array(a) => a[0].as_str().unwrap_or_default(),
                _ => "",
            })
            .collect();
        assert_eq!(words, ["花", "が", "飾られている", "。"]);
        assert!(card.notes.iter().any(|n| n.contains("passive")));
        assert!(card.notes.iter().any(|n| n.starts_with("ている")));
        assert!(units_fit(&card));
    }

    #[test]
    fn spaces_lines_and_numbers() {
        let card = build(&mined("本日は この\n記念すべき日を", "記念", "きねん", Some((7, 2))), analyzer(), &fake());
        assert_eq!(card.sentence, "本日は この記念すべき日を");
        assert_eq!(card.sentence_hiragana, "ほんじつは このきねんすべきひを");
        assert_eq!(card.entries.iter().map(|e| e.kanji.as_str()).collect::<String>(), "記念");
        assert!(units_fit(&card));
        let card = build(&mined("３人で行って来ます", "行く", "いく", None), analyzer(), &fake());
        assert!(units_fit(&card));
        assert!(card.sentence_hiragana.starts_with("３にんでいって"));
    }

    #[test]
    fn readings_split_with_sound_changes() {
        let f = fake();
        assert_eq!(split_reading(&['日', '記'], "にっき", &f), Some(vec!["にっ".into(), "き".into()]));
        assert_eq!(split_reading(&['地', '震'], "じしん", &f), Some(vec!["じ".into(), "しん".into()]));
        assert_eq!(split_reading(&['地', '震'], "きょう", &f), None);
    }
}
