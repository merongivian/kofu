//! Audio and subtitle languages from a release's name, for any source.
//!
//! Every stream add-on (torrent, debrid or direct link) passes along the
//! release name or filename, and uploaders describe languages there:
//! `JAPANESE`, `Dual Audio`, `MULTi`, `SUB ITA`, `ESub`, `VOSTFR`,
//! `[English Dub]`… The words around a language say what it is for: next to
//! "sub" it's a subtitle, otherwise it's audio. Labelled lines that some
//! add-ons write (`🔊 Japanese`, `💬 English`, `Audio: …`, `Subs: …`) are read
//! directly. Some add-ons' flag line (🇫🇷 / 🇮🇹, a mix of audio and subtitle
//! languages) is only a fallback when the name says nothing.

use serde::{Deserialize, Serialize};

/// What a release has for audio, as far as its name tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Audio {
    /// Japanese only, or nothing noted (original audio, which for Japanese
    /// titles is Japanese).
    Japanese,
    /// Japanese plus other tracks (dual/multi audio): larger files.
    Multi,
    /// Dubbed or another language only: no Japanese track.
    Other,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Languages {
    /// ISO 639-1 codes named as audio (in order of appearance).
    pub audio: Vec<String>,
    /// ISO 639-1 codes named as subtitles.
    pub subs: Vec<String>,
    /// "Multi-Subs" and the like: several subtitle tracks, unnamed.
    pub multi_subs: bool,
    /// "Dual/Multi Audio", "MULTi": several audio tracks, maybe unnamed.
    pub multi_audio: bool,
    /// "Dubbed", "Dub": a dubbed track.
    pub dubbed: bool,
    /// "RAW", "Original": the original (Japanese) track is there.
    pub original: bool,
}

impl Languages {
    pub fn verdict(&self) -> Audio {
        let japanese = self.original || self.audio.iter().any(|l| l == "ja");
        let others = self.audio.iter().any(|l| l != "ja");
        if japanese {
            return if others || self.multi_audio || self.dubbed { Audio::Multi } else { Audio::Japanese };
        }
        if self.multi_audio {
            // Dual/multi releases of Japanese titles keep the original track.
            return Audio::Multi;
        }
        if others || self.dubbed {
            return Audio::Other;
        }
        Audio::Japanese // nothing noted: original audio
    }

    fn add_audio(&mut self, code: &str) {
        if !self.audio.iter().any(|l| l == code) {
            self.audio.push(code.to_string());
        }
    }

    fn add_sub(&mut self, code: &str) {
        if !self.subs.iter().any(|l| l == code) {
            self.subs.push(code.to_string());
        }
    }
}

/// Words that name a language, mapped to ISO 639-1. Deliberately leaves out
/// short codes that are also ordinary words in titles ("it", "de", "en",
/// "por", "vie", "fin"…).
fn language(word: &str) -> Option<&'static str> {
    Some(match word {
        "jap" | "jpn" | "japanese" | "jp" | "ja" | "日本語" => "ja",
        "eng" | "english" => "en",
        "fre" | "fra" | "french" | "truefrench" | "vf" | "vff" | "vfq" | "vfi" | "vf2" => "fr",
        "ita" | "italian" | "italiano" => "it",
        "ger" | "deu" | "german" | "deutsch" => "de",
        "spa" | "esp" | "spanish" | "castellano" | "español" | "espanol" | "latino" | "lat" => "es",
        "portuguese" | "pt" | "ptbr" | "brazilian" | "dublado" => "pt",
        "rus" | "russian" | "mvo" | "dvo" | "avo" => "ru",
        "ukr" | "ukrainian" => "uk",
        "hin" | "hindi" => "hi",
        "tam" | "tamil" => "ta",
        "tel" | "telugu" => "te",
        "chs" | "cht" | "chinese" | "mandarin" | "cantonese" | "big5" => "zh",
        "kor" | "korean" => "ko",
        "ara" | "arabic" => "ar",
        "thai" => "th",
        "vietnamese" => "vi",
        "indonesian" => "id",
        "pol" | "polish" | "lektor" => "pl",
        "tur" | "turkish" => "tr",
        "gre" | "greek" => "el",
        "cze" | "czech" => "cs",
        "hun" | "hungarian" => "hu",
        "dut" | "dutch" => "nl",
        "swe" | "swedish" => "sv",
        "norwegian" => "no",
        "danish" => "da",
        "finnish" => "fi",
        "heb" | "hebrew" => "he",
        "romanian" => "ro",
        _ => return None,
    })
}

fn is_sub_word(word: &str) -> bool {
    matches!(
        word,
        "sub" | "subs" | "subbed" | "subtitle" | "subtitles" | "subtitled" | "softsub" | "softsubs" | "hardsub"
            | "hardsubs" | "multisub" | "multisubs" | "esub" | "esubs" | "legendado" | "legendas" | "vostfr"
            | "vosta" | "vose" | "vost" | "napisy"
    )
}

/// Flags (regional-indicator pairs) → language, for the fallback.
fn flag_language(flag: &str) -> Option<&'static str> {
    Some(match flag {
        "🇯🇵" => "ja",
        "🇫🇷" => "fr",
        "🇮🇹" => "it",
        "🇩🇪" => "de",
        "🇪🇸" | "🇲🇽" => "es",
        "🇵🇹" | "🇧🇷" => "pt",
        "🇷🇺" => "ru",
        "🇺🇦" => "uk",
        "🇮🇳" => "hi",
        "🇨🇳" | "🇹🇼" | "🇭🇰" => "zh",
        "🇰🇷" => "ko",
        "🇵🇱" => "pl",
        "🇹🇷" => "tr",
        "🇬🇷" => "el",
        "🇨🇿" => "cs",
        "🇭🇺" => "hu",
        "🇳🇱" => "nl",
        "🇸🇦" => "ar",
        "🇹🇭" => "th",
        "🇻🇳" => "vi",
        _ => return None, // 🇬🇧 is mostly English subtitles: ignore it
    })
}

fn words(line: &str) -> Vec<String> {
    line.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '+')
        .flat_map(|w| w.split('+'))
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// A release name as words plus the brackets between them, so "[Eng Sub]
/// [Japanese]" keeps Japanese out of the subtitle group.
#[derive(Debug, PartialEq)]
enum Token {
    Word(String),
    Open,
    Close,
    /// "+" as in "JAP+Sub": Japanese audio plus subtitles.
    Plus,
}

fn tokens(line: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut Vec<Token>| {
        if !word.is_empty() {
            out.push(Token::Word(std::mem::take(word).to_lowercase()));
        }
    };
    for c in line.chars() {
        match c {
            '[' | '(' | '{' | '【' | '「' => {
                flush(&mut word, &mut out);
                out.push(Token::Open);
            }
            ']' | ')' | '}' | '】' | '」' | '|' | '¦' | '/' | ',' => {
                flush(&mut word, &mut out);
                out.push(Token::Close);
            }
            '+' => {
                flush(&mut word, &mut out);
                out.push(Token::Plus);
            }
            c if c.is_alphanumeric() => word.push(c),
            _ => flush(&mut word, &mut out),
        }
    }
    flush(&mut word, &mut out);
    out
}

/// Read a release's languages from everything a stream add-on wrote about it
/// (title, description, filename), one item per line.
pub fn languages(text: &str) -> Languages {
    let mut found = Languages::default();
    let mut flags = Vec::new();

    for line in text.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_lowercase();

        // Labelled lines from add-ons that spell it out.
        let audio_label = ["🔊", "🗣", "audio:", "audio -", "languages:", "language:"]
            .iter()
            .find_map(|p| lower.strip_prefix(p));
        let sub_label = ["💬", "📝", "subs:", "subtitles:", "subtitle:"].iter().find_map(|p| lower.strip_prefix(p));
        if let Some(rest) = audio_label {
            for w in words(rest) {
                if let Some(code) = language(&w) {
                    found.add_audio(code);
                }
            }
            continue;
        }
        if let Some(rest) = sub_label {
            for w in words(rest) {
                if let Some(code) = language(&w) {
                    found.add_sub(code);
                }
            }
            continue;
        }

        // Flag-only bits (Some add-ons' language line), kept for the fallback.
        let indicators: Vec<char> = trimmed.chars().filter(|c| ('\u{1F1E6}'..='\u{1F1FF}').contains(c)).collect();
        flags.extend(indicators.chunks(2).map(|pair| pair.iter().collect::<String>()));

        let t = tokens(trimmed);
        let word_at = |k: usize| match t.get(k) {
            Some(Token::Word(w)) => Some(w.as_str()),
            _ => None,
        };
        let mut i = 0;
        while i < t.len() {
            let Some(word) = word_at(i) else {
                i += 1;
                continue;
            };
            let next = word_at(i + 1);
            match word {
                // "Multi-Subs" / "multi sub": several subtitle tracks.
                "multi" | "dual" if next.is_some_and(is_sub_word) => {
                    found.multi_subs = true;
                    i += 2;
                    continue;
                }
                "multi" | "dual" | "multiaudio" | "dualaudio" => found.multi_audio = true,
                "dub" | "dubbed" | "dubs" | "doblado" => found.dubbed = true,
                "raw" | "raws" | "original" | "orig" => found.original = true,
                _ if is_sub_word(word) => {
                    match word {
                        "multisub" | "multisubs" => found.multi_subs = true,
                        "esub" | "esubs" => found.add_sub("en"),
                        "vostfr" => {
                            found.add_sub("fr");
                            found.original = true;
                        }
                        "vosta" | "vose" => {
                            found.add_sub("es");
                            found.original = true;
                        }
                        "vost" => found.original = true,
                        "legendado" | "legendas" => found.original = true,
                        _ => {}
                    }
                    // "Eng Sub": a lone language just before is a subtitle, not
                    // audio. Not in "ENG JAP sub" (the end of an audio list) or
                    // "JAP+Sub" (Japanese audio plus subtitles).
                    let before = i.checked_sub(1).and_then(word_at).and_then(language);
                    let list = i.checked_sub(2).and_then(word_at).and_then(language).is_some();
                    if let Some(code) = before.filter(|_| !list) {
                        found.audio.retain(|l| l != code);
                        found.add_sub(code);
                    }
                    // "SUB ITA ENG" / "Sub (Rus Eng)": languages right after are
                    // subtitles, up to the end of the bracket group.
                    let mut j = i + 1;
                    if t.get(j) == Some(&Token::Open) {
                        j += 1;
                    }
                    while let Some(code) = word_at(j).and_then(language) {
                        found.add_sub(code);
                        j += 1;
                    }
                    i = j;
                    continue;
                }
                _ => {
                    if let Some(code) = language(word) {
                        // "English Dub" → English audio (dubbed).
                        found.add_audio(code);
                    }
                }
            }
            i += 1;
        }

        // Cyrillic release names are Russian releases (voice-over audio),
        // unless they say the original track is included.
        if trimmed.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c)) {
            found.add_audio("ru");
        }
    }

    // Nothing in the name about audio: fall back to the flags.
    if found.audio.is_empty() && !found.multi_audio && !found.dubbed && !found.original {
        for flag in &flags {
            // A flag for a language the name gives as subtitles is that subtitle.
            if let Some(code) = flag_language(flag).filter(|code| !found.subs.iter().any(|s| s == code)) {
                found.add_audio(code);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn audio(text: &str) -> Audio {
        languages(text).verdict()
    }

    #[test]
    fn audio_from_real_release_names() {
        use Audio::*;
        let cases = [
            ("Spirited.Away.2001.JAPANESE.1080p.BluRay.x265-VXT", Japanese),
            ("[Group] Sousou no Frieren - 01v3 (1080p) [9F4DAB7F].mkv", Japanese),
            ("Spirited.Away.2001.1080p.BluRay.x264.DTS-WiKi\n👤 8 💾 13.1 GB ⚙️ Some source", Japanese),
            ("[moon] Alice in Borderland - Season 1 1080p WEBRip x264 AC3 MultiSubs\nMulti Subs / 🇯🇵", Japanese),
            ("[Judas] Sousou no Frieren - S01E01 [1080p][HEVC x265 10bit][Multi-Subs]", Japanese),
            ("Spirited Away 2001 1080p (DUAL) BluRay HEVC x265 5.1 BONE\nDubbed / Dual Audio / 🇬🇧", Multi),
            ("La.Città.Incantata.2001.4K.SDR.2160p.WEBDL Ita Eng Jap x265-NAHOM\n🇬🇧 / 🇮🇹", Multi),
            ("Le Voyage de Chihiro (2001) MULTi-FRENCH/VOSTFR 1080p 10bits BluRay", Multi),
            ("Frieren Beyond Journeys End S01 1080p NF WEB-DL AAC2.0 H 264 MULTi-VARYG", Multi),
            ("[EMBER] Frieren (2023) (Season 1) [1080p] [Dual Audio HEVC WEBRip DDP]", Multi),
            ("Алиса в Пограничье / Alice in Borderland [2020 WEB-DL 2160p] MVO (LostFilm) + Original + Sub (Rus Eng)", Multi),
            ("Spirited Away 2001 x264 720p Esub BluRay Dual Audio Japanese Hindi\nDubbed / Dual Audio / 🇬🇧 / 🇮🇳", Multi),
            ("Alice in Borderland S01 DUBBED 1080p WEBRip x265-\nAlice.in.Borderland.S01E01.DUBBED.1080p.mp4", Other),
            ("[TRC] Frieren - Beyond Journey's End - S01 [English Dub] [CR WEB-RIP 1080p]", Other),
            ("Alice.in.Borderland.S01.FRENCH.WEB.XviD-EXTREME\n🇫🇷", Other),
            ("Spirited Away 2001 1080p Bluray x264 Greek Audio-Sexmeup\n🇬🇷", Other),
            ("Alice in Borderland S01 720p WEB-DL [Hindi + English] x264 - KatmovieHD.se", Other),
            ("Провожающая в последний путь Фрирен / Sousou no Frieren [01x01 из 24] (2023) WEBRip 1080p\n🇷🇺", Other),
            ("Alice.In.Borderland.1x01.Episodio.1.iTALiAN.NFRip.XviD-Pir8.avi", Other),
            // Subtitle languages are not audio.
            ("Shoplifters.2018.1080p.BluRay.x264.SUB.ITA\n🇮🇹", Japanese),
            ("Drive My Car 2021 1080p BluRay [Eng Sub]", Japanese),
            ("Tokyo Story 1953 720p BluRay ESubs\n🇬🇧", Japanese),
            ("Le Voyage de Chihiro 2001 VOSTFR 1080p\n🇫🇷", Japanese),
            ("Spirited Away [Movie] [RUS(int) UKR ENG JAP+Sub] [2001 BDRemux]", Multi),
            ("Spirited Away [HDTV 720p Ac3 ITA aac ENG JAP sub ITA ENG JAP]", Multi),
            ("Studio Ghibli - Movie Collection [SD.H265.AC3.ITA.JAP.SUB.ITA][576p]", Multi),
            ("Sen to Chihiro no Kamikakushi 720p Legendado PT-BR\n🇵🇹", Japanese),
            ("A Viagem de Chihiro (2001) DVDRip MP4 Dublado pt-BR\nDubbed / 🇵🇹", Other),
            ("Spirited.Away.2001.Eng.1080p.BluRay.x264.ESubs.[2.4GB]", Other),
            ("Spirited Away 2001 NORDiC ENG 1080p WEB-DL\n🇬🇧 / 🇩🇰 / 🇫🇮 / 🇸🇪 / 🇳🇴", Other),
            // Labelled lines (debrid / aggregator add-ons).
            ("Some.Show.S01E01.1080p.WEB-DL\n🔊 Japanese | English\n💬 English, Spanish", Multi),
            ("Some.Show.S01E01.1080p.WEB-DL\n🔊 English\n💬 Japanese", Other),
        ];
        for (text, expected) in cases {
            assert_eq!(audio(text), expected, "{text}\n{:?}", languages(text));
        }
    }

    #[test]
    fn subtitle_languages() {
        let l = languages("Movie.2020.1080p.BluRay.SUB.ITA.ENG");
        assert_eq!(l.subs, vec!["it", "en"]);
        assert!(l.audio.is_empty());
        let l = languages("Movie [Eng Sub] [Japanese]");
        assert_eq!((l.audio.clone(), l.subs.clone()), (vec!["ja".to_string()], vec!["en".to_string()]));
        let l = languages("Show S01 [JPN Subs] 1080p");
        assert_eq!(l.subs, vec!["ja"]);
        assert!(languages("Show [Multi-Subs]").multi_subs);
        assert_eq!(languages("Movie.VOSTFR.1080p").subs, vec!["fr"]);
    }
}
