//! Second subtitles, in the viewer's own language, shown beside the Japanese.
//!
//! Sources, best first: a track inside the video in that language; the
//! OpenSubtitles add-on Stremio uses (free, by IMDb id); and, if the user
//! turned it on, a machine translation of the Japanese subtitles
//! (`translate`).

use std::time::Duration;

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;

use crate::identity::{MediaIdentity, MediaKind};
use crate::media::MediaInfo;
use crate::subtitle_sources;
use crate::subtitles::Cue;

/// A language second subtitles can be in.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Language {
    /// Setting value and Google Translate target.
    pub code: &'static str,
    pub name: &'static str,
    /// Listed first in the language menu.
    pub common: bool,
    /// Language tags video tracks use for it.
    #[serde(skip)]
    pub track_tags: &'static [&'static str],
    /// OpenSubtitles' language codes.
    #[serde(skip)]
    pub opensubtitles: &'static [&'static str],
    /// DeepL target, when DeepL has the language.
    #[serde(skip)]
    pub deepl: Option<&'static str>,
}

/// Every language Google Translate can produce (machine translation works
/// for all of them); OpenSubtitles and video tracks are matched by code.
pub const LANGUAGES: &[Language] = &[
    Language { code: "af", name: "Afrikaans", common: false, track_tags: &["afr", "af", "afrikaans"], opensubtitles: &["afr"], deepl: None },
    Language { code: "sq", name: "Albanian", common: false, track_tags: &["sqi", "alb", "sq", "albanian"], opensubtitles: &["sqi"], deepl: None },
    Language { code: "am", name: "Amharic", common: false, track_tags: &["amh", "am", "amharic"], opensubtitles: &["amh"], deepl: None },
    Language { code: "ar", name: "Arabic", common: false, track_tags: &["ara", "ar", "arabic"], opensubtitles: &["ara"], deepl: Some("AR") },
    Language { code: "hy", name: "Armenian", common: false, track_tags: &["hye", "arm", "hy", "armenian"], opensubtitles: &["hye"], deepl: None },
    Language { code: "az", name: "Azerbaijani", common: false, track_tags: &["aze", "az", "azerbaijani"], opensubtitles: &["aze"], deepl: None },
    Language { code: "eu", name: "Basque", common: false, track_tags: &["eus", "baq", "eu", "basque"], opensubtitles: &["eus"], deepl: None },
    Language { code: "be", name: "Belarusian", common: false, track_tags: &["bel", "be", "belarusian"], opensubtitles: &["bel"], deepl: None },
    Language { code: "bn", name: "Bengali", common: false, track_tags: &["ben", "bn", "bengali"], opensubtitles: &["ben"], deepl: None },
    Language { code: "bs", name: "Bosnian", common: false, track_tags: &["bos", "bs", "bosnian"], opensubtitles: &["bos"], deepl: None },
    Language { code: "bg", name: "Bulgarian", common: false, track_tags: &["bul", "bg", "bulgarian"], opensubtitles: &["bul"], deepl: Some("BG") },
    Language { code: "my", name: "Burmese", common: false, track_tags: &["mya", "bur", "my", "burmese"], opensubtitles: &["mya"], deepl: None },
    Language { code: "ca", name: "Catalan", common: false, track_tags: &["cat", "ca", "catalan"], opensubtitles: &["cat"], deepl: None },
    Language { code: "ceb", name: "Cebuano", common: false, track_tags: &["ceb", "cebuano"], opensubtitles: &["ceb"], deepl: None },
    Language { code: "ny", name: "Chichewa", common: false, track_tags: &["nya", "ny", "chichewa"], opensubtitles: &["nya"], deepl: None },
    Language { code: "zh-CN", name: "Chinese (Simplified)", common: true, track_tags: &["zho", "chi", "zh", "chinese"], opensubtitles: &["zho", "zht"], deepl: Some("ZH-HANS") },
    Language { code: "zh-TW", name: "Chinese (Traditional)", common: false, track_tags: &["zho", "chi", "zh", "chinese"], opensubtitles: &["zht", "zho"], deepl: Some("ZH-HANT") },
    Language { code: "co", name: "Corsican", common: false, track_tags: &["cos", "co", "corsican"], opensubtitles: &["cos"], deepl: None },
    Language { code: "hr", name: "Croatian", common: false, track_tags: &["hrv", "hr", "croatian"], opensubtitles: &["hrv"], deepl: None },
    Language { code: "cs", name: "Czech", common: false, track_tags: &["ces", "cze", "cs", "czech"], opensubtitles: &["ces"], deepl: Some("CS") },
    Language { code: "da", name: "Danish", common: false, track_tags: &["dan", "da", "danish"], opensubtitles: &["dan"], deepl: Some("DA") },
    Language { code: "nl", name: "Dutch", common: false, track_tags: &["nld", "dut", "nl", "dutch"], opensubtitles: &["nld"], deepl: Some("NL") },
    Language { code: "en", name: "English", common: true, track_tags: &["eng", "en", "english"], opensubtitles: &["eng"], deepl: Some("EN-US") },
    Language { code: "eo", name: "Esperanto", common: false, track_tags: &["epo", "eo", "esperanto"], opensubtitles: &["epo"], deepl: None },
    Language { code: "et", name: "Estonian", common: false, track_tags: &["est", "et", "estonian"], opensubtitles: &["est"], deepl: Some("ET") },
    Language { code: "fil", name: "Filipino", common: false, track_tags: &["fil", "tgl", "tl", "filipino"], opensubtitles: &["fil"], deepl: None },
    Language { code: "fi", name: "Finnish", common: false, track_tags: &["fin", "fi", "finnish"], opensubtitles: &["fin"], deepl: Some("FI") },
    Language { code: "fr", name: "French", common: true, track_tags: &["fra", "fre", "fr", "french"], opensubtitles: &["fra"], deepl: Some("FR") },
    Language { code: "fy", name: "Frisian", common: false, track_tags: &["fry", "fy", "frisian"], opensubtitles: &["fry"], deepl: None },
    Language { code: "gl", name: "Galician", common: false, track_tags: &["glg", "gl", "galician"], opensubtitles: &["glg"], deepl: None },
    Language { code: "ka", name: "Georgian", common: false, track_tags: &["kat", "geo", "ka", "georgian"], opensubtitles: &["kat"], deepl: None },
    Language { code: "de", name: "German", common: true, track_tags: &["deu", "ger", "de", "german"], opensubtitles: &["deu"], deepl: Some("DE") },
    Language { code: "el", name: "Greek", common: false, track_tags: &["ell", "gre", "el", "greek"], opensubtitles: &["ell"], deepl: Some("EL") },
    Language { code: "gu", name: "Gujarati", common: false, track_tags: &["guj", "gu", "gujarati"], opensubtitles: &["guj"], deepl: None },
    Language { code: "ht", name: "Haitian Creole", common: false, track_tags: &["hat", "ht", "haitian creole"], opensubtitles: &["hat"], deepl: None },
    Language { code: "ha", name: "Hausa", common: false, track_tags: &["hau", "ha", "hausa"], opensubtitles: &["hau"], deepl: None },
    Language { code: "haw", name: "Hawaiian", common: false, track_tags: &["haw", "hawaiian"], opensubtitles: &["haw"], deepl: None },
    Language { code: "iw", name: "Hebrew", common: false, track_tags: &["heb", "he", "hebrew"], opensubtitles: &["heb"], deepl: None },
    Language { code: "hi", name: "Hindi", common: false, track_tags: &["hin", "hi", "hindi"], opensubtitles: &["hin"], deepl: None },
    Language { code: "hmn", name: "Hmong", common: false, track_tags: &["hmn", "hmong"], opensubtitles: &["hmn"], deepl: None },
    Language { code: "hu", name: "Hungarian", common: false, track_tags: &["hun", "hu", "hungarian"], opensubtitles: &["hun"], deepl: Some("HU") },
    Language { code: "is", name: "Icelandic", common: false, track_tags: &["isl", "ice", "is", "icelandic"], opensubtitles: &["isl"], deepl: None },
    Language { code: "ig", name: "Igbo", common: false, track_tags: &["ibo", "ig", "igbo"], opensubtitles: &["ibo"], deepl: None },
    Language { code: "id", name: "Indonesian", common: false, track_tags: &["ind", "id", "indonesian"], opensubtitles: &["ind"], deepl: Some("ID") },
    Language { code: "ga", name: "Irish", common: false, track_tags: &["gle", "ga", "irish"], opensubtitles: &["gle"], deepl: None },
    Language { code: "it", name: "Italian", common: false, track_tags: &["ita", "it", "italian"], opensubtitles: &["ita"], deepl: Some("IT") },
    Language { code: "jw", name: "Javanese", common: false, track_tags: &["jav", "jv", "javanese"], opensubtitles: &["jav"], deepl: None },
    Language { code: "kn", name: "Kannada", common: false, track_tags: &["kan", "kn", "kannada"], opensubtitles: &["kan"], deepl: None },
    Language { code: "kk", name: "Kazakh", common: false, track_tags: &["kaz", "kk", "kazakh"], opensubtitles: &["kaz"], deepl: None },
    Language { code: "km", name: "Khmer", common: false, track_tags: &["khm", "km", "khmer"], opensubtitles: &["khm"], deepl: None },
    Language { code: "rw", name: "Kinyarwanda", common: false, track_tags: &["kin", "rw", "kinyarwanda"], opensubtitles: &["kin"], deepl: None },
    Language { code: "ko", name: "Korean", common: true, track_tags: &["kor", "ko", "korean"], opensubtitles: &["kor"], deepl: Some("KO") },
    Language { code: "ku", name: "Kurdish", common: false, track_tags: &["kur", "ku", "kurdish"], opensubtitles: &["kur"], deepl: None },
    Language { code: "ky", name: "Kyrgyz", common: false, track_tags: &["kir", "ky", "kyrgyz"], opensubtitles: &["kir"], deepl: None },
    Language { code: "lo", name: "Lao", common: false, track_tags: &["lao", "lo"], opensubtitles: &["lao"], deepl: None },
    Language { code: "la", name: "Latin", common: false, track_tags: &["lat", "la", "latin"], opensubtitles: &["lat"], deepl: None },
    Language { code: "lv", name: "Latvian", common: false, track_tags: &["lav", "lv", "latvian"], opensubtitles: &["lav"], deepl: Some("LV") },
    Language { code: "lt", name: "Lithuanian", common: false, track_tags: &["lit", "lt", "lithuanian"], opensubtitles: &["lit"], deepl: Some("LT") },
    Language { code: "lb", name: "Luxembourgish", common: false, track_tags: &["ltz", "lb", "luxembourgish"], opensubtitles: &["ltz"], deepl: None },
    Language { code: "mk", name: "Macedonian", common: false, track_tags: &["mkd", "mac", "mk", "macedonian"], opensubtitles: &["mkd"], deepl: None },
    Language { code: "mg", name: "Malagasy", common: false, track_tags: &["mlg", "mg", "malagasy"], opensubtitles: &["mlg"], deepl: None },
    Language { code: "ms", name: "Malay", common: false, track_tags: &["msa", "may", "ms", "malay"], opensubtitles: &["msa"], deepl: None },
    Language { code: "ml", name: "Malayalam", common: false, track_tags: &["mal", "ml", "malayalam"], opensubtitles: &["mal"], deepl: None },
    Language { code: "mt", name: "Maltese", common: false, track_tags: &["mlt", "mt", "maltese"], opensubtitles: &["mlt"], deepl: None },
    Language { code: "mi", name: "Maori", common: false, track_tags: &["mri", "mao", "mi", "maori"], opensubtitles: &["mri"], deepl: None },
    Language { code: "mr", name: "Marathi", common: false, track_tags: &["mar", "mr", "marathi"], opensubtitles: &["mar"], deepl: None },
    Language { code: "mn", name: "Mongolian", common: false, track_tags: &["mon", "mn", "mongolian"], opensubtitles: &["mon"], deepl: None },
    Language { code: "ne", name: "Nepali", common: false, track_tags: &["nep", "ne", "nepali"], opensubtitles: &["nep"], deepl: None },
    Language { code: "no", name: "Norwegian", common: false, track_tags: &["nor", "nob", "no", "norwegian"], opensubtitles: &["nor"], deepl: Some("NB") },
    Language { code: "or", name: "Odia", common: false, track_tags: &["ori", "or", "odia"], opensubtitles: &["ori"], deepl: None },
    Language { code: "ps", name: "Pashto", common: false, track_tags: &["pus", "ps", "pashto"], opensubtitles: &["pus"], deepl: None },
    Language { code: "fa", name: "Persian", common: false, track_tags: &["fas", "per", "fa", "persian"], opensubtitles: &["fas"], deepl: None },
    Language { code: "pl", name: "Polish", common: false, track_tags: &["pol", "pl", "polish"], opensubtitles: &["pol"], deepl: Some("PL") },
    Language { code: "pt", name: "Portuguese", common: true, track_tags: &["por", "pt", "portuguese"], opensubtitles: &["pob", "por"], deepl: Some("PT-BR") },
    Language { code: "pa", name: "Punjabi", common: false, track_tags: &["pan", "pa", "punjabi"], opensubtitles: &["pan"], deepl: None },
    Language { code: "ro", name: "Romanian", common: false, track_tags: &["ron", "rum", "ro", "romanian"], opensubtitles: &["ron"], deepl: Some("RO") },
    Language { code: "ru", name: "Russian", common: false, track_tags: &["rus", "ru", "russian"], opensubtitles: &["rus"], deepl: Some("RU") },
    Language { code: "sm", name: "Samoan", common: false, track_tags: &["smo", "sm", "samoan"], opensubtitles: &["smo"], deepl: None },
    Language { code: "gd", name: "Scots Gaelic", common: false, track_tags: &["gla", "gd", "scots gaelic"], opensubtitles: &["gla"], deepl: None },
    Language { code: "sr", name: "Serbian", common: false, track_tags: &["srp", "sr", "serbian"], opensubtitles: &["srp"], deepl: None },
    Language { code: "st", name: "Sesotho", common: false, track_tags: &["sot", "st", "sesotho"], opensubtitles: &["sot"], deepl: None },
    Language { code: "sn", name: "Shona", common: false, track_tags: &["sna", "sn", "shona"], opensubtitles: &["sna"], deepl: None },
    Language { code: "sd", name: "Sindhi", common: false, track_tags: &["snd", "sd", "sindhi"], opensubtitles: &["snd"], deepl: None },
    Language { code: "si", name: "Sinhala", common: false, track_tags: &["sin", "si", "sinhala"], opensubtitles: &["sin"], deepl: None },
    Language { code: "sk", name: "Slovak", common: false, track_tags: &["slk", "slo", "sk", "slovak"], opensubtitles: &["slk"], deepl: Some("SK") },
    Language { code: "sl", name: "Slovenian", common: false, track_tags: &["slv", "sl", "slovenian"], opensubtitles: &["slv"], deepl: Some("SL") },
    Language { code: "so", name: "Somali", common: false, track_tags: &["som", "so", "somali"], opensubtitles: &["som"], deepl: None },
    Language { code: "es", name: "Spanish", common: true, track_tags: &["spa", "es", "spanish"], opensubtitles: &["spa", "spn", "ea"], deepl: Some("ES") },
    Language { code: "su", name: "Sundanese", common: false, track_tags: &["sun", "su", "sundanese"], opensubtitles: &["sun"], deepl: None },
    Language { code: "sw", name: "Swahili", common: false, track_tags: &["swa", "sw", "swahili"], opensubtitles: &["swa"], deepl: None },
    Language { code: "sv", name: "Swedish", common: false, track_tags: &["swe", "sv", "swedish"], opensubtitles: &["swe"], deepl: Some("SV") },
    Language { code: "tg", name: "Tajik", common: false, track_tags: &["tgk", "tg", "tajik"], opensubtitles: &["tgk"], deepl: None },
    Language { code: "ta", name: "Tamil", common: false, track_tags: &["tam", "ta", "tamil"], opensubtitles: &["tam"], deepl: None },
    Language { code: "tt", name: "Tatar", common: false, track_tags: &["tat", "tt", "tatar"], opensubtitles: &["tat"], deepl: None },
    Language { code: "te", name: "Telugu", common: false, track_tags: &["tel", "te", "telugu"], opensubtitles: &["tel"], deepl: None },
    Language { code: "th", name: "Thai", common: false, track_tags: &["tha", "th", "thai"], opensubtitles: &["tha"], deepl: None },
    Language { code: "tr", name: "Turkish", common: false, track_tags: &["tur", "tr", "turkish"], opensubtitles: &["tur"], deepl: Some("TR") },
    Language { code: "tk", name: "Turkmen", common: false, track_tags: &["tuk", "tk", "turkmen"], opensubtitles: &["tuk"], deepl: None },
    Language { code: "uk", name: "Ukrainian", common: false, track_tags: &["ukr", "uk", "ukrainian"], opensubtitles: &["ukr"], deepl: Some("UK") },
    Language { code: "ur", name: "Urdu", common: false, track_tags: &["urd", "ur", "urdu"], opensubtitles: &["urd"], deepl: None },
    Language { code: "ug", name: "Uyghur", common: false, track_tags: &["uig", "ug", "uyghur"], opensubtitles: &["uig"], deepl: None },
    Language { code: "uz", name: "Uzbek", common: false, track_tags: &["uzb", "uz", "uzbek"], opensubtitles: &["uzb"], deepl: None },
    Language { code: "vi", name: "Vietnamese", common: false, track_tags: &["vie", "vi", "vietnamese"], opensubtitles: &["vie"], deepl: None },
    Language { code: "cy", name: "Welsh", common: false, track_tags: &["cym", "wel", "cy", "welsh"], opensubtitles: &["cym"], deepl: None },
    Language { code: "xh", name: "Xhosa", common: false, track_tags: &["xho", "xh", "xhosa"], opensubtitles: &["xho"], deepl: None },
    Language { code: "yi", name: "Yiddish", common: false, track_tags: &["yid", "yi", "yiddish"], opensubtitles: &["yid"], deepl: None },
    Language { code: "yo", name: "Yoruba", common: false, track_tags: &["yor", "yo", "yoruba"], opensubtitles: &["yor"], deepl: None },
    Language { code: "zu", name: "Zulu", common: false, track_tags: &["zul", "zu", "zulu"], opensubtitles: &["zul"], deepl: None },
];

pub fn language(code: &str) -> Option<&'static Language> {
    LANGUAGES.iter().find(|l| l.code == code)
}

/// The video's text track in `language` with full dialogue: "Signs & Songs"
/// and forced tracks only cover on-screen text and lyrics.
pub fn pick_track(info: &MediaInfo, language: &Language) -> Option<usize> {
    let partial = |title: &str| {
        let t = title.to_lowercase();
        t.contains("sign") || t.contains("song") || t.contains("forced") || t.contains("karaoke")
    };
    let matching: Vec<_> = info
        .subtitles
        .iter()
        .filter(|t| t.language.as_deref().is_some_and(|l| language.track_tags.contains(&l)))
        .collect();
    let full = |t: &&crate::media::Track| !t.title.as_deref().is_some_and(partial);
    let named_full = |t: &&crate::media::Track| {
        t.title.as_deref().is_some_and(|title| {
            let t = title.to_lowercase();
            t.contains("full") || t.contains("dialog")
        })
    };
    matching
        .iter()
        .find(|t| named_full(t))
        .or_else(|| matching.iter().find(|t| full(t)))
        .map(|t| t.index)
}

/// OpenSubtitles' video id for `identity`: `movie/tt…` or `series/tt…:S:E`
/// with IMDb/TVDB-style numbering (anime entries are mapped back to it).
async fn opensubtitles_id(identity: &MediaIdentity) -> Option<String> {
    let mut imdb = identity.imdb.clone();
    if identity.kind == MediaKind::Movie {
        return imdb.map(|imdb| format!("movie/{imdb}"));
    }
    let episode = identity.episode?;
    let mut season_episode = (identity.season.unwrap_or(1), identity.tv_episode.unwrap_or(episode));
    if let (true, Some(anilist), None) = (identity.is_anime(), identity.anilist, identity.tv_episode) {
        // An anime entry's own episode → the show's season/episode.
        let url = format!("https://api.ani.zip/mappings?anilist_id={anilist}");
        if let Ok(body) = get_json(&url).await {
            let ep = &body["episodes"][episode.to_string()];
            if let (Some(s), Some(e)) = (ep["seasonNumber"].as_u64(), ep["episodeNumber"].as_u64()) {
                season_episode = (s as u32, e as u32);
            }
            if imdb.is_none() {
                imdb = body["mappings"]["imdb_id"].as_str().map(str::to_string);
            }
        }
    }
    imdb.map(|imdb| format!("series/{imdb}:{}:{}", season_episode.0, season_episode.1))
}

/// Subtitles in `language` from OpenSubtitles, most downloaded first; the
/// first file that downloads and parses wins. `None` when it has none.
pub async fn opensubtitles(identity: &MediaIdentity, language: &Language) -> Result<Option<(String, Vec<Cue>)>> {
    let urls: Vec<String> = opensubtitles_list(identity)
        .await?
        .into_iter()
        .filter(|(lang, _)| language.opensubtitles.contains(&lang.as_str()))
        .map(|(_, url)| url)
        .take(3)
        .collect();
    for url in urls {
        if let Ok((_, cues)) = subtitle_sources::load_candidate(None, &url, "opensubtitles.srt", None).await {
            return Ok(Some((format!("{} · OpenSubtitles", language.name), cues)));
        }
    }
    Ok(None)
}

/// Every subtitle OpenSubtitles has for `identity`: (language code, URL).
async fn opensubtitles_list(identity: &MediaIdentity) -> Result<Vec<(String, String)>> {
    let Some(id) = opensubtitles_id(identity).await else { return Ok(Vec::new()) };
    let body = get_json(&format!("https://opensubtitles-v3.strem.io/subtitles/{id}.json"))
        .await
        .context("contacting OpenSubtitles")?;
    Ok(body["subtitles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| Some((s["lang"].as_str()?.to_string(), s["url"].as_str()?.to_string())))
        .collect())
}

/// Languages with real subtitles for this video: its own full-dialogue
/// tracks, plus what OpenSubtitles has. Everything else needs translation.
pub async fn available_languages(info: &MediaInfo, identity: Option<&MediaIdentity>) -> Vec<&'static str> {
    let mut codes: Vec<&'static str> =
        LANGUAGES.iter().filter(|l| pick_track(info, l).is_some()).map(|l| l.code).collect();
    if let Some(identity) = identity {
        if let Ok(list) = opensubtitles_list(identity).await {
            for language in LANGUAGES {
                if !codes.contains(&language.code)
                    && list.iter().any(|(lang, _)| language.opensubtitles.contains(&lang.as_str()))
                {
                    codes.push(language.code);
                }
            }
        }
    }
    codes
}

async fn get_json(url: &str) -> Result<Value> {
    let client = reqwest::Client::builder()
        .user_agent("Kotoba/0.1 (Japanese video player)")
        .timeout(Duration::from_secs(20))
        .build()?;
    Ok(client.get(url).send().await?.error_for_status()?.json().await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::Track;

    fn track(index: usize, language: &str, title: Option<&str>) -> Track {
        Track {
            index,
            codec: "ass".into(),
            language: Some(language.into()),
            title: title.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn full_dialogue_track_over_signs() {
        let info = MediaInfo {
            subtitles: vec![
                track(3, "eng", Some("Signs/Songs [deanzel]")),
                track(4, "eng", Some("English (Edited) [WhyNot]")),
                track(5, "spa", None),
            ],
            ..Default::default()
        };
        let english = language("en").unwrap();
        assert_eq!(pick_track(&info, english), Some(4));
        assert_eq!(pick_track(&info, language("es").unwrap()), Some(5));
        assert_eq!(pick_track(&info, language("fr").unwrap()), None);
    }
}
