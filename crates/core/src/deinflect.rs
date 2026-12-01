//! Japanese deinflection: turn a conjugated surface form back into candidate
//! dictionary forms (食べさせられなかった → 食べる), Yomitan-style.
//!
//! Each rule swaps a suffix and records the word class the result belongs to.
//! Rules chain: after `なかった → ない` the word is an i-adjective, so only
//! rules that accept an i-adjective may apply next (`ない → る`, …). A
//! candidate only matches a dictionary entry whose part of speech agrees.

use std::sync::OnceLock;

pub const V1: u32 = 1; // ichidan
pub const V5: u32 = 1 << 1; // godan
pub const VK: u32 = 1 << 2; // 来る
pub const VS: u32 = 1 << 3; // する
pub const VZ: u32 = 1 << 4; // ずる
pub const ADJ_I: u32 = 1 << 5;

/// Word-class bits from a dictionary entry's `rules` field ("v1 vt" …).
pub fn rules_from_tags(tags: &str) -> u32 {
    tags.split_whitespace()
        .map(|tag| match tag {
            "v1" | "v1-s" => V1,
            t if t.starts_with("v5") => V5,
            "vk" => VK,
            "vs" | "vs-i" | "vs-s" => VS,
            "vz" => VZ,
            "adj-i" | "adj-ix" => ADJ_I,
            _ => 0,
        })
        .fold(0, |acc, bit| acc | bit)
}

#[derive(Debug, Clone)]
struct Rule {
    from: String,
    to: String,
    /// Classes the inflected word must belong to; 0 = only the raw surface form.
    rules_in: u32,
    rules_out: u32,
    reason: &'static str,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub term: String,
    /// 0 when no rule was applied (matches any entry).
    pub rules: u32,
    /// Outermost first, e.g. ["past", "negative", "passive"].
    pub reasons: Vec<&'static str>,
}

/// One verb paradigm: every form is a full suffix that replaces `dict`.
struct Paradigm {
    dict: &'static str,
    class: u32,
    renyou: String,
    mizen: String,
    te: String,
    ta: String,
    katei: String,
    imperative: Vec<String>,
    volitional: String,
    potential: Vec<String>,
    passive: String,
    causative: String,
}

fn godan(dict: &'static str, a: &str, i: &str, e: &str, o: &str, te: &str, ta: &str) -> Paradigm {
    Paradigm {
        dict,
        class: V5,
        renyou: i.into(),
        mizen: a.into(),
        te: te.into(),
        ta: ta.into(),
        katei: e.into(),
        imperative: vec![e.into()],
        volitional: format!("{o}う"),
        potential: vec![format!("{e}る")],
        passive: format!("{a}れる"),
        causative: format!("{a}せる"),
    }
}

fn with_stem(stem: &str, p: Paradigm, dict: &'static str) -> Paradigm {
    let s = |x: &String| format!("{stem}{x}");
    Paradigm {
        dict,
        class: p.class,
        renyou: s(&p.renyou),
        mizen: s(&p.mizen),
        te: s(&p.te),
        ta: s(&p.ta),
        katei: s(&p.katei),
        imperative: p.imperative.iter().map(s).collect(),
        volitional: s(&p.volitional),
        potential: p.potential.iter().map(s).collect(),
        passive: s(&p.passive),
        causative: s(&p.causative),
    }
}

fn paradigms() -> Vec<Paradigm> {
    let mut list = vec![
        Paradigm {
            dict: "る",
            class: V1,
            renyou: String::new(),
            mizen: String::new(),
            te: "て".into(),
            ta: "た".into(),
            katei: "れ".into(),
            imperative: vec!["ろ".into(), "よ".into()],
            volitional: "よう".into(),
            potential: vec!["られる".into(), "れる".into()],
            passive: "られる".into(),
            causative: "させる".into(),
        },
        godan("う", "わ", "い", "え", "お", "って", "った"),
        godan("く", "か", "き", "け", "こ", "いて", "いた"),
        godan("ぐ", "が", "ぎ", "げ", "ご", "いで", "いだ"),
        godan("す", "さ", "し", "せ", "そ", "して", "した"),
        godan("つ", "た", "ち", "て", "と", "って", "った"),
        godan("ぬ", "な", "に", "ね", "の", "んで", "んだ"),
        godan("ぶ", "ば", "び", "べ", "ぼ", "んで", "んだ"),
        godan("む", "ま", "み", "め", "も", "んで", "んだ"),
        godan("る", "ら", "り", "れ", "ろ", "って", "った"),
        // 行く is the one godan く verb with って/った.
        with_stem("行", godan("く", "か", "き", "け", "こ", "って", "った"), "行く"),
        with_stem("い", godan("く", "か", "き", "け", "こ", "って", "った"), "いく"),
        Paradigm {
            dict: "する",
            class: VS,
            renyou: "し".into(),
            mizen: "し".into(),
            te: "して".into(),
            ta: "した".into(),
            katei: "すれ".into(),
            imperative: vec!["しろ".into(), "せよ".into()],
            volitional: "しよう".into(),
            potential: vec![],
            passive: "される".into(),
            causative: "させる".into(),
        },
    ];
    for (dict, stem) in [("くる", ""), ("来る", "来")] {
        let k = |kana: &str, kanji: &str| if stem.is_empty() { kana.to_string() } else { kanji.to_string() };
        list.push(Paradigm {
            dict,
            class: VK,
            renyou: k("き", "来"),
            mizen: k("こ", "来"),
            te: k("きて", "来て"),
            ta: k("きた", "来た"),
            katei: k("くれ", "来れ"),
            imperative: vec![k("こい", "来い")],
            volitional: k("こよう", "来よう"),
            potential: vec![k("こられる", "来られる"), k("これる", "来れる")],
            passive: k("こられる", "来られる"),
            causative: k("こさせる", "来させる"),
        });
    }
    list
}

fn build_rules() -> Vec<Rule> {
    let mut rules = Vec::new();
    let mut add = |from: String, to: &str, rules_in: u32, rules_out: u32, reason: &'static str| {
        if !from.is_empty() && from != to {
            rules.push(Rule { from, to: to.to_string(), rules_in, rules_out, reason });
        }
    };

    for p in paradigms() {
        let (d, c) = (p.dict, p.class);
        let r = &p.renyou;
        add(format!("{r}ます"), d, 0, c, "polite");
        add(format!("{r}ました"), d, 0, c, "polite past");
        add(format!("{r}ません"), d, 0, c, "polite negative");
        add(format!("{r}ませんでした"), d, 0, c, "polite past negative");
        add(format!("{r}ましょう"), d, 0, c, "polite volitional");
        add(format!("{r}まして"), d, 0, c, "polite te");
        add(format!("{r}たい"), d, ADJ_I, c, "want");
        add(format!("{r}なさい"), d, 0, c, "polite imperative");
        add(format!("{r}ながら"), d, 0, c, "while");
        add(format!("{r}そう"), d, 0, c, "seemingly");
        add(format!("{r}すぎる"), d, V1, c, "too much");
        add(format!("{r}やすい"), d, ADJ_I, c, "easy to");
        add(format!("{r}にくい"), d, ADJ_I, c, "hard to");
        add(format!("{r}たがる"), d, V5, c, "wants");
        if !r.is_empty() && c != V1 {
            add(r.clone(), d, 0, c, "stem");
        }

        let m = &p.mizen;
        add(format!("{m}ない"), d, ADJ_I, c, "negative");
        add(format!("{m}ず"), d, 0, c, "negative");
        add(format!("{m}ずに"), d, 0, c, "without");
        add(format!("{m}ぬ"), d, 0, c, "negative");
        add(format!("{m}ん"), d, 0, c, "negative");
        add(format!("{m}なきゃ"), d, 0, c, "must");
        add(format!("{m}なくちゃ"), d, 0, c, "must");
        add(format!("{m}ないで"), d, 0, c, "without");

        let te = &p.te;
        add(te.clone(), d, 0, c, "te");
        add(format!("{te}も"), d, 0, c, "even if");
        add(format!("{te}いる"), d, V1, c, "progressive");
        add(format!("{te}る"), d, V1, c, "progressive");
        add(format!("{te}しまう"), d, V5, c, "completely");
        add(format!("{te}おく"), d, V5, c, "in advance");
        add(format!("{te}ある"), d, V5, c, "resultative");
        add(format!("{te}ください"), d, 0, c, "please");
        let contracted = |end: &str| {
            te.strip_suffix('て')
                .map(|s| format!("{s}{}", end.replace('X', "ち")))
                .or_else(|| te.strip_suffix('で').map(|s| format!("{s}{}", end.replace('X', "じ"))))
        };
        if let Some(form) = contracted("Xゃう") {
            add(form, d, V5, c, "completely");
        }
        if let Some(stem) = te.strip_suffix('て') {
            add(format!("{stem}とく"), d, V5, c, "in advance");
        } else if let Some(stem) = te.strip_suffix('で') {
            add(format!("{stem}どく"), d, V5, c, "in advance");
        }

        let ta = &p.ta;
        add(ta.clone(), d, 0, c, "past");
        add(format!("{ta}ら"), d, 0, c, "conditional");
        add(format!("{ta}り"), d, 0, c, "and so on");

        add(format!("{}ば", p.katei), d, 0, c, "conditional");
        for form in &p.imperative {
            add(form.clone(), d, 0, c, "imperative");
        }
        add(p.volitional.clone(), d, 0, c, "volitional");
        for form in &p.potential {
            add(form.clone(), d, V1, c, "potential");
        }
        add(p.passive.clone(), d, V1, c, "passive");
        add(p.causative.clone(), d, V1, c, "causative");
    }

    // 勉強する → 勉強: JMdict lists する-verbs as nouns tagged "vs".
    add("する".into(), "", VS, VS, "suru verb");

    // i-adjectives
    let a = ADJ_I;
    add("く".into(), "い", 0, a, "adverbial");
    add("くて".into(), "い", 0, a, "te");
    add("かった".into(), "い", 0, a, "past");
    add("かったら".into(), "い", 0, a, "conditional");
    add("ければ".into(), "い", 0, a, "conditional");
    add("くない".into(), "い", ADJ_I, a, "negative");
    add("さ".into(), "い", 0, a, "noun");
    add("そう".into(), "い", 0, a, "seemingly");
    add("すぎる".into(), "い", V1, a, "too much");
    add("くなる".into(), "い", V5, a, "become");
    add("かろう".into(), "い", 0, a, "presumptive");
    add("くても".into(), "い", 0, a, "even if");
    add("がる".into(), "い", V5, a, "shows signs of");

    rules
}

fn rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(build_rules)
}

/// All candidate dictionary forms of `source`, including `source` itself.
pub fn deinflect(source: &str) -> Vec<Candidate> {
    let mut results = vec![Candidate { term: source.to_string(), rules: 0, reasons: Vec::new() }];
    let mut i = 0;
    while i < results.len() && results.len() < 256 {
        let current = results[i].clone();
        for rule in rules() {
            if current.rules != 0 && current.rules & rule.rules_in == 0 {
                continue;
            }
            let Some(stem) = current.term.strip_suffix(rule.from.as_str()) else {
                continue;
            };
            if stem.is_empty() && rule.to.chars().count() < 2 {
                continue;
            }
            let term = format!("{stem}{}", rule.to);
            let mut reasons = vec![rule.reason];
            reasons.extend(current.reasons.iter().copied());
            let candidate = Candidate { term, rules: rule.rules_out, reasons };
            if !results.contains(&candidate) {
                results.push(candidate);
            }
        }
        i += 1;
    }
    results
}

/// カタカナ → ひらがな (readings in dictionaries are hiragana).
pub fn katakana_to_hiragana(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'ァ'..='ヶ' => char::from_u32(c as u32 - 0x60).unwrap_or(c),
            _ => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finds(surface: &str, term: &str, class: u32) -> bool {
        deinflect(surface)
            .iter()
            .any(|c| c.term == term && (c.rules == 0 || c.rules & class != 0))
    }

    #[test]
    fn common_forms() {
        assert!(finds("食べさせられなかった", "食べる", V1));
        assert!(finds("読んでいます", "読む", V5));
        assert!(finds("書いた", "書く", V5));
        assert!(finds("行った", "行く", V5));
        assert!(finds("泳いで", "泳ぐ", V5));
        assert!(finds("話しましょう", "話す", V5));
        assert!(finds("待たなければ", "待つ", V5));
        assert!(finds("食べちゃった", "食べる", V1));
        assert!(finds("高くなかった", "高い", ADJ_I));
        assert!(finds("見たくない", "見る", V1));
        assert!(finds("勉強した", "勉強する", VS));
        assert!(finds("勉強したくない", "勉強", VS));
        assert!(finds("来なかった", "来る", VK));
        assert!(finds("きます", "くる", VK));
        assert!(finds("読める", "読む", V5));
        assert!(finds("言ってる", "言う", V5));
    }

    #[test]
    fn class_constraints_hold() {
        // 食べた is not a godan past of 食ぶ… only v1 食べる.
        let found = deinflect("食べた");
        assert!(found.iter().any(|c| c.term == "食べる" && c.rules & V1 != 0));
        assert_eq!(katakana_to_hiragana("カタカナ"), "かたかな");
    }
}
