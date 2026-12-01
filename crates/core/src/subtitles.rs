//! Subtitle parsing into plain timed cues the webview renders as real,
//! hoverable text over the video.
//!
//! ASS styling is intentionally dropped: the overlay is for reading and
//! looking words up, not typesetting. Positioned lines (signs) and vector
//! drawings are flagged so the UI can leave them out of the dialogue line.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    /// Plain text, lines separated by `\n`.
    pub text: String,
    /// ASS style name, empty for SRT/VTT.
    pub style: String,
    /// True for `\pos`/`\move` lines, which are usually on-screen signs.
    pub positioned: bool,
}

/// Parse ASS/SSA, SRT or WebVTT, sniffed from the content.
pub fn parse(content: &str) -> Vec<Cue> {
    let content = content.trim_start_matches('\u{feff}');
    let mut cues = if content.contains("[Events]") || content.contains("Dialogue:") {
        parse_ass(content)
    } else {
        parse_srt_like(content)
    };
    cues.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.end.total_cmp(&b.end)));
    cues
}

/// Merge cue lists (e.g. from several transcode jobs), dropping duplicates.
pub fn merge(lists: impl IntoIterator<Item = Vec<Cue>>) -> Vec<Cue> {
    let mut all: Vec<Cue> = lists.into_iter().flatten().collect();
    all.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.text.cmp(&b.text)));
    all.dedup_by(|b, a| {
        (a.start - b.start).abs() < 0.02 && (a.end - b.end).abs() < 0.02 && a.text == b.text
    });
    all
}

fn parse_ass(content: &str) -> Vec<Cue> {
    let mut in_events = false;
    // Default v4+ field order, overridden by the section's Format line.
    let mut fields: Vec<String> = [
        "layer", "start", "end", "style", "name", "marginl", "marginr", "marginv", "effect",
        "text",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let mut cues = Vec::new();

    for line in content.lines() {
        let line = line.trim_end_matches('\r');
        if line.starts_with('[') {
            in_events = line.trim().eq_ignore_ascii_case("[events]");
            continue;
        }
        if !in_events {
            continue;
        }
        if let Some(format) = line.strip_prefix("Format:") {
            fields = format.split(',').map(|f| f.trim().to_lowercase()).collect();
            continue;
        }
        let Some(rest) = line.strip_prefix("Dialogue:") else {
            continue;
        };

        // Text is the last field and may itself contain commas.
        let parts: Vec<&str> = rest.trim_start().splitn(fields.len(), ',').collect();
        if parts.len() != fields.len() {
            continue;
        }
        let field = |name: &str| {
            fields
                .iter()
                .position(|f| f == name)
                .map(|i| parts[i].trim())
        };
        let (Some(start), Some(end), Some(raw)) = (
            field("start").and_then(parse_ass_time),
            field("end").and_then(parse_ass_time),
            fields.iter().position(|f| f == "text").map(|i| parts[i]),
        ) else {
            continue;
        };
        if field("effect").is_some_and(|e| e.to_lowercase().starts_with("karaoke")) {
            continue;
        }

        let tags = override_tags(raw);
        // `\p1`… switches to vector drawing mode: shapes, not text.
        if tags.iter().any(|t| is_drawing_tag(t)) {
            continue;
        }
        let text = clean_ass_text(raw);
        if text.is_empty() {
            continue;
        }

        cues.push(Cue {
            start,
            end,
            text,
            style: field("style").unwrap_or_default().to_string(),
            positioned: tags
                .iter()
                .any(|t| t.contains("\\pos(") || t.contains("\\move(")),
        });
    }
    cues
}

fn override_tags(raw: &str) -> Vec<&str> {
    let mut tags = Vec::new();
    let mut rest = raw;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}') else { break };
        tags.push(&rest[open + 1..open + close]);
        rest = &rest[open + close + 1..];
    }
    tags
}

fn is_drawing_tag(tag: &str) -> bool {
    tag.split('\\').any(|t| {
        t.strip_prefix('p')
            .and_then(|n| n.trim().parse::<u32>().ok())
            .is_some_and(|n| n > 0)
    })
}

fn clean_ass_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut depth = 0;
    for c in raw.chars() {
        match c {
            '{' => depth += 1,
            '}' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.replace("\\N", "\n")
        .replace("\\n", "\n")
        .replace("\\h", " ")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// `h:mm:ss.cc`
fn parse_ass_time(value: &str) -> Option<f64> {
    let mut parts = value.trim().split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let s: f64 = parts.next()?.parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + s)
}

/// SRT and WebVTT share the `start --> end` block shape.
fn parse_srt_like(content: &str) -> Vec<Cue> {
    let normalized = content.replace("\r\n", "\n");
    let mut cues = Vec::new();
    for block in normalized.split("\n\n") {
        let mut lines = block.lines().skip_while(|l| !l.contains("-->"));
        let Some(timing) = lines.next() else { continue };
        let mut times = timing.split("-->");
        let (Some(start), Some(end)) = (
            times.next().and_then(parse_srt_time),
            times
                .next()
                .and_then(|t| t.split_whitespace().next())
                .and_then(parse_srt_time),
        ) else {
            continue;
        };
        let text = lines
            .map(strip_html_tags)
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if text.is_empty() {
            continue;
        }
        cues.push(Cue {
            start,
            end,
            text,
            style: String::new(),
            positioned: false,
        });
    }
    cues
}

fn strip_html_tags(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_tag = false;
    for c in line.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">")
}

/// `hh:mm:ss,mmm`, `hh:mm:ss.mmm` or `mm:ss.mmm` (VTT).
fn parse_srt_time(value: &str) -> Option<f64> {
    let value = value.trim().replace(',', ".");
    let parts: Vec<&str> = value.split(':').collect();
    let (h, m, s) = match parts.as_slice() {
        [h, m, s] => (h.parse::<f64>().ok()?, m.parse::<f64>().ok()?, s.parse::<f64>().ok()?),
        [m, s] => (0.0, m.parse::<f64>().ok()?, s.parse::<f64>().ok()?),
        _ => return None,
    };
    Some(h * 3600.0 + m * 60.0 + s)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASS: &str = "[Script Info]\nTitle: x\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:02.00,0:00:05.00,Default,,0,0,0,,{\\i1}今日は、いい天気\\Nですね。{\\i0}\nDialogue: 0,0:00:02.00,0:00:05.00,Sign,,0,0,0,,{\\pos(960,100)}看板\nDialogue: 0,0:00:03.00,0:00:04.00,Sign,,0,0,0,,{\\p1}m 0 0 l 100 0 100 100{\\p0}\n";

    #[test]
    fn parses_ass() {
        let cues = parse(ASS);
        assert_eq!(cues.len(), 2);
        let dialogue = cues.iter().find(|c| !c.positioned).unwrap();
        assert_eq!(dialogue.text, "今日は、いい天気\nですね。");
        assert_eq!((dialogue.start, dialogue.end), (2.0, 5.0));
        assert!(cues.iter().any(|c| c.positioned && c.text == "看板"));
    }

    #[test]
    fn parses_srt_and_vtt() {
        let srt = "1\n00:00:01,500 --> 00:00:03,000\n<i>そうですね</i>\n\n2\n00:01:00,000 --> 00:01:02,250\n行こう！\n";
        let cues = parse(srt);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "そうですね");
        assert_eq!(cues[1].start, 60.0);

        let vtt = "WEBVTT\n\n00:05.000 --> 00:06.000 align:start\nはい\n";
        assert_eq!(parse(vtt)[0].start, 5.0);
    }

    #[test]
    fn merge_dedups() {
        let a = parse(ASS);
        let merged = merge([a.clone(), a]);
        assert_eq!(merged.len(), 2);
    }
}
