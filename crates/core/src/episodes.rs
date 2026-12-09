//! Season and episode numbers in file names: which file of a season pack
//! is the episode asked for ("第3話", "S01E03", "Show - 03", "#03"…).

/// What a stream request is for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Wanted {
    Movie,
    Episode { season: u32, episode: u32 },
}

/// Season and episode numbers a file or release name gives, and whether
/// it covers several episodes.
#[derive(Debug, Default, PartialEq)]
pub struct Numbers {
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub batch: bool,
}

/// Does a file name inside a torrent hold this episode? For picking the
/// episode out of a season pack.
pub fn file_is_episode(name: &str, season: u32, episode: u32) -> bool {
    let n = numbers(name);
    n.episode == Some(episode) && !n.batch && n.season.is_none_or(|s| s == season)
}

pub fn numbers(title: &str) -> Numbers {
    let text: String = title.chars().map(fold_width).collect();
    let lower = text.to_lowercase();
    let mut out = Numbers::default();

    if ["batch", "complete", "全話", "bd-box", "dvd-box"].iter().any(|w| lower.contains(w))
        || (lower.contains('全') && lower.contains('話'))
        || has_range(&lower)
    {
        out.batch = true;
    }
    // S01E03
    if let Some((season, episode)) = season_episode(&lower) {
        out.season = Some(season);
        out.episode = Some(episode);
        return out;
    }
    out.season = season_marker(&lower);
    // 第3話 / 第03回, #03, ep03, episode 3, "Title - 03", "03話"
    out.episode = number_between(&text, "第", &['話', '回'])
        .or_else(|| number_after(&lower, &["#", "episode ", "episode", "ep ", "ep.", "ep", " e"]))
        .or_else(|| number_after(&lower, &[" - "]))
        .or_else(|| number_before(&text, '話'));
    out
}

/// "01-12", "第1～10話": a run of episodes (not a date, not 1920x1080).
fn has_range(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if matches!(c, '-' | '~' | '～' | '〜') && i > 0 && i + 1 < chars.len() {
            let before = chars[..i].iter().rev().take_while(|c| c.is_ascii_digit()).count();
            let after = chars[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
            if (1..=3).contains(&before) && (1..=3).contains(&after) {
                // Not inside a token like "h264-9minus" or "x265-group":
                // before may only be "e"/"p" (ep01-12), after no letter.
                let lead = (i - before).checked_sub(1).and_then(|s| chars.get(s));
                let trail = chars.get(i + 1 + after);
                let lead_ok = lead.is_none_or(|c| !c.is_ascii_digit() && *c != '-' && (!c.is_ascii_alphabetic() || matches!(c, 'e' | 'p')));
                let trail_ok = trail.is_none_or(|c| !c.is_ascii_digit() && *c != '-' && !c.is_ascii_alphabetic());
                if lead_ok && trail_ok {
                    return true;
                }
            }
        }
    }
    false
}

/// "s01e03", or "s11" on its own (a season) → (season, episode).
fn season_episode(text: &str) -> Option<(u32, u32)> {
    let chars: Vec<char> = text.chars().collect();
    for i in 0..chars.len() {
        if chars[i] != 's' || (i > 0 && chars[i - 1].is_alphanumeric()) {
            continue;
        }
        let Some((season, used)) = digits(&chars[i + 1..]) else { continue };
        let rest = &chars[i + 1 + used..];
        if rest.first() == Some(&'e') {
            if let Some((episode, _)) = digits(&rest[1..]) {
                return Some((season, episode));
            }
        }
    }
    None
}

/// "Season 2", "Season1", "S11" (alone), "第2期", "2nd Season".
fn season_marker(text: &str) -> Option<u32> {
    number_after(text, &["season ", "season"])
        .or_else(|| number_between(text, "第", &['期']))
        .or_else(|| {
            let at = ["nd season", "rd season", "th season", "st season"].iter().find_map(|w| text.find(w))?;
            let chars: Vec<char> = text[..at].chars().collect();
            let count = chars.iter().rev().take_while(|c| c.is_ascii_digit()).count();
            chars[chars.len() - count..].iter().collect::<String>().parse().ok()
        })
        .or_else(|| {
            // A lone "s11" token (s + digits, not followed by e + digits).
            let chars: Vec<char> = text.chars().collect();
            (0..chars.len()).find_map(|i| {
                if chars[i] != 's' || (i > 0 && chars[i - 1].is_alphanumeric()) {
                    return None;
                }
                let (season, used) = digits(&chars[i + 1..])?;
                chars.get(i + 1 + used).is_none_or(|c| !c.is_alphanumeric()).then_some(season)
            })
        })
}

/// Number right after one of `markers` ("#03" → 3).
fn number_after(text: &str, markers: &[&str]) -> Option<u32> {
    for marker in markers {
        let mut from = 0;
        while let Some(at) = text[from..].find(marker) {
            let start = from + at + marker.len();
            let chars: Vec<char> = text[start..].chars().collect();
            if let Some((n, used)) = digits(&chars) {
                // Not part of a longer token like "e2023" or "x264".
                let next = chars.get(used);
                if next.is_none_or(|c| !c.is_alphanumeric() || *c == 'v' || *c == '話') && n < 2000 {
                    return Some(n);
                }
            }
            from = start;
        }
    }
    None
}

/// Number between `open` and one of `close` ("第3話" → 3).
fn number_between(text: &str, open: &str, close: &[char]) -> Option<u32> {
    let mut from = 0;
    while let Some(at) = text[from..].find(open) {
        let start = from + at + open.len();
        let chars: Vec<char> = text[start..].chars().collect();
        if let Some((n, used)) = digits(&chars) {
            if chars.get(used).is_some_and(|c| close.contains(c)) {
                return Some(n);
            }
        }
        from = start;
    }
    None
}

/// Number right before `close` ("03話" → 3).
fn number_before(text: &str, close: char) -> Option<u32> {
    let chars: Vec<char> = text.chars().collect();
    let at = chars.iter().position(|c| *c == close)?;
    let count = chars[..at].iter().rev().take_while(|c| c.is_ascii_digit()).count();
    if count == 0 {
        return None;
    }
    chars[at - count..at].iter().collect::<String>().parse().ok()
}

/// Leading ASCII digits (1–4) → (number, how many chars).
fn digits(chars: &[char]) -> Option<(u32, usize)> {
    let count = chars.iter().take_while(|c| c.is_ascii_digit()).count();
    if count == 0 || count > 4 {
        return None;
    }
    Some((chars[..count].iter().collect::<String>().parse().ok()?, count))
}

/// Full-width ASCII (ＡＢＣ１２３) to normal.
fn fold_width(c: char) -> char {
    match c {
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        _ => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(title: &str) -> (Option<u32>, Option<u32>, bool) {
        let n = numbers(title);
        (n.season, n.episode, n.batch)
    }

    #[test]
    fn reads_episode_and_season_numbers() {
        assert_eq!(n("[TV] あいの里 第3話 (NF 1920x1080 AAC).mp4"), (None, Some(3), false));
        assert_eq!(n("あいの里 #03 [1080p]"), (None, Some(3), false));
        assert_eq!(n("Love Village S03E19 1080p WEB H264"), (Some(3), Some(19), false));
        assert_eq!(n("[Group] Show - 07 [1080p][x264]"), (None, Some(7), false));
        assert_eq!(n("ドラマ 第２期 第１２話"), (Some(2), Some(12), false));
        assert_eq!(n("Show 2nd Season - 04"), (Some(2), Some(4), false));
        assert_eq!(n("[Group] 孤独のグルメ / Kodoku no Gurume Season1 [WEBDL] [1080p]"), (Some(1), None, false));
        assert_eq!(n("[Group] Solitary Gourmet/Kodoku no Gurume S11 + SP [1080p]"), (Some(11), None, false));
    }

    #[test]
    fn spots_batches_not_dates_or_resolutions() {
        assert!(n("あいの里 第1-10話").2);
        assert!(n("[Group] Show (01-12) [1080p]").2);
        assert!(n("Show 全10話").2);
        assert!(n("Show Complete Series").2);
        assert!(!n("[20230203][番組] 2023-02-03 [1080p]").2);
        assert!(!n("Show - 03 [1920x1080]").2);
        assert!(!n("Love Village S03E19 1080p WEB H264-Group").2);
        assert!(!n("Show 1080p x265-10bit").2);
        assert!(n("Show ep01-12 [1080p]").2);
    }

    #[test]
    fn picks_the_episode_file_in_a_pack() {
        assert!(file_is_episode("Kodoku.no.Gurume.S01E03.1080p.mkv", 1, 3));
        assert!(file_is_episode("孤独のグルメ 第3話.mp4", 1, 3));
        assert!(!file_is_episode("孤独のグルメ 第13話.mp4", 1, 3));
        assert!(!file_is_episode("Kodoku.no.Gurume.S02E03.mkv", 1, 3));
    }
}
