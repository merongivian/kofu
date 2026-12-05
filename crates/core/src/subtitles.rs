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

/// Parse ASS/SSA, SRT, WebVTT or TTML (IMSC/DFXP, what streaming services
/// serve), sniffed from the content.
pub fn parse(content: &str) -> Vec<Cue> {
    let content = content.trim_start_matches('\u{feff}');
    let mut cues = if content.contains("[Events]") || content.contains("Dialogue:") {
        parse_ass(content)
    } else if is_ttml(content) {
        parse_ttml(content)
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

// ------------------------------------------------------------------ ttml ---

/// TTML documents start with a `<tt` root (after an optional XML prolog).
fn is_ttml(content: &str) -> bool {
    let head: String = content.chars().take(2000).collect();
    head.contains("<tt ") || head.contains("<tt>") || head.contains(":tt ")
}

/// TTML (IMSC 1.x, DFXP): each `<p begin end>` is a cue; `<br/>` breaks
/// lines; ruby annotations (`tts:ruby="text"`) are left out, the base text
/// kept, since Kotoba draws its own furigana.
fn parse_ttml(content: &str) -> Vec<Cue> {
    let rate = |name: &str| attribute(content.split('>').find(|t| t.contains("<tt")).unwrap_or(""), name);
    let tick_rate = rate("tickRate").and_then(|v| v.parse::<f64>().ok()).unwrap_or(10_000_000.0);
    let frame_rate = rate("frameRate").and_then(|v| v.parse::<f64>().ok()).unwrap_or(30.0);
    let time = |value: String| parse_ttml_time(&value, tick_rate, frame_rate);

    let mut cues = Vec::new();
    let mut rest = content;
    while let Some(open) = find_tag(rest, "p") {
        rest = &rest[open..];
        let Some(tag_end) = rest.find('>') else { break };
        let tag = &rest[..tag_end];
        let self_closing = tag.ends_with('/');
        let body_start = tag_end + 1;
        let body_end = if self_closing { body_start } else { closing_p(&rest[body_start..]).map_or(rest.len(), |e| body_start + e) };
        let body = &rest[body_start..body_end];
        let (Some(start), Some(end)) = (attribute(tag, "begin").and_then(&time), attribute(tag, "end").and_then(&time)) else {
            rest = &rest[body_end..];
            continue;
        };
        let text = ttml_text(body);
        if !text.is_empty() && end > start {
            cues.push(Cue { start, end, text, style: String::new(), positioned: false });
        }
        rest = &rest[body_end..];
    }
    cues
}

/// Start of the next `<p` element (not `<param`, `<pre`…), with or without
/// a namespace prefix (`<tt:p`).
fn find_tag(text: &str, name: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(at) = text[from..].find('<') {
        let start = from + at;
        let rest = &text[start + 1..];
        let local = rest.split_once(':').filter(|(prefix, _)| !prefix.contains([' ', '>', '/'])).map_or(rest, |(_, l)| l);
        if local.starts_with(name) && local[name.len()..].starts_with([' ', '>', '/', '\n', '\t', '\r']) {
            return Some(start);
        }
        from = start + 1;
    }
    None
}

/// Where the `</p>` closing the current paragraph starts.
fn closing_p(body: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(at) = body[from..].find("</") {
        let start = from + at;
        let name = body[start + 2..].split('>').next().unwrap_or("");
        let local = name.rsplit(':').next().unwrap_or(name).trim();
        if local == "p" {
            return Some(start);
        }
        from = start + 2;
    }
    None
}

/// Value of `name="…"` in a tag, with or without a namespace prefix.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let mut from = 0;
    while let Some(at) = tag[from..].find(name) {
        let start = from + at;
        let before = tag[..start].chars().last();
        let after = &tag[start + name.len()..];
        if before.is_none_or(|c| c == ' ' || c == ':' || c == '\n' || c == '\t') {
            if let Some(after_eq) = after.trim_start().strip_prefix('=') {
                let after_eq = after_eq.trim_start();
                let quote = after_eq.chars().next()?;
                if quote == '"' || quote == '\'' {
                    let value = &after_eq[1..];
                    return value.find(quote).map(|end| value[..end].to_string());
                }
            }
        }
        from = start + name.len();
    }
    None
}

/// Text of a paragraph: tags dropped, `<br/>` → newline, ruby readings left
/// out, entities decoded, whitespace inside lines collapsed.
fn ttml_text(body: &str) -> String {
    let mut out = String::new();
    // Depth of spans being skipped (ruby text), per open span.
    let mut spans: Vec<bool> = Vec::new();
    let mut rest = body;
    while !rest.is_empty() {
        if let Some(stripped) = rest.strip_prefix('<') {
            let Some(end) = stripped.find('>') else { break };
            let tag = &stripped[..end];
            let name = tag.trim_start_matches('/').split([' ', '/', '\n', '\t']).next().unwrap_or("");
            let local = name.rsplit(':').next().unwrap_or(name);
            if local == "br" {
                out.push('\n');
            } else if local == "span" {
                if tag.starts_with('/') {
                    spans.pop();
                } else if !tag.ends_with('/') {
                    let ruby = attribute(tag, "ruby").unwrap_or_default();
                    spans.push(ruby == "text" || ruby == "textContainer");
                }
            }
            rest = &stripped[end + 1..];
        } else {
            let next = rest.find('<').unwrap_or(rest.len());
            if !spans.iter().any(|skip| *skip) {
                // Layout whitespace (newlines in the file) is a space; only <br/> breaks lines.
                out.push_str(&decode_entities(&rest[..next]).replace(['\n', '\r', '\t'], " "));
            }
            rest = &rest[next..];
        }
    }
    out.split('\n')
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let Some(end) = tail.find(';').filter(|e| *e <= 10) else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let entity = &tail[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix("#x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// TTML times: `00:01:02.500`, `00:01:02:12` (frames), `123456789t`
/// (ticks), `62.5s`, `62500ms`, `1.5m`, `0.1h`.
fn parse_ttml_time(value: &str, tick_rate: f64, frame_rate: f64) -> Option<f64> {
    let value = value.trim();
    for (unit, scale) in [("ms", 0.001), ("h", 3600.0), ("m", 60.0), ("s", 1.0)] {
        if let Some(number) = value.strip_suffix(unit) {
            if let Ok(n) = number.parse::<f64>() {
                return Some(n * scale);
            }
        }
    }
    if let Some(ticks) = value.strip_suffix('t') {
        return ticks.parse::<f64>().ok().map(|t| t / tick_rate);
    }
    let parts: Vec<&str> = value.split(':').collect();
    match parts.as_slice() {
        [h, m, s] => Some(h.parse::<f64>().ok()? * 3600.0 + m.parse::<f64>().ok()? * 60.0 + s.parse::<f64>().ok()?),
        [h, m, s, f] => Some(
            h.parse::<f64>().ok()? * 3600.0
                + m.parse::<f64>().ok()? * 60.0
                + s.parse::<f64>().ok()?
                + f.parse::<f64>().ok()? / frame_rate,
        ),
        _ => None,
    }
}

#[cfg(test)]
mod ttml_tests {
    use super::*;

    #[test]
    fn netflix_imsc_with_ticks_and_ruby() {
        let doc = r#"<?xml version="1.0" encoding="utf-8"?>
<tt xmlns="http://www.w3.org/ns/ttml" xmlns:tts="http://www.w3.org/ns/ttml#styling"
    xmlns:ttp="http://www.w3.org/ns/ttml#parameter" ttp:tickRate="10000000">
  <body><div>
    <p begin="56256256t" end="81281281t" region="r1"><span style="s1">（男性）</span><br/>
      <span tts:ruby="container"><span tts:ruby="base">今日</span><span tts:ruby="text">きょう</span></span>は
      いい天気だね&amp;</p>
    <p begin="90000000t" end="100000000t">次の行</p>
    <p begin="00:00:12.000" end="00:00:13:15">フレーム</p>
  </div></body>
</tt>"#;
        let cues = parse(doc);
        assert_eq!(cues.len(), 3);
        assert!((cues[0].start - 5.6256256).abs() < 1e-6);
        assert!((cues[0].end - 8.1281281).abs() < 1e-6);
        assert_eq!(cues[0].text, "（男性）\n今日は いい天気だね&");
        assert_eq!(cues[1].text, "次の行");
        assert!((cues[2].end - 13.5).abs() < 1e-6); // 15 frames at 30 fps
    }

    #[test]
    fn prefixed_dfxp_and_seconds() {
        let doc = r#"<tt:tt xmlns:tt="http://www.w3.org/ns/ttml"><tt:body><tt:div>
            <tt:p begin="1.5s" end="3000ms">一行目<tt:br/>二行目</tt:p>
            <tt:p begin="4s" end="5s"/>
        </tt:div></tt:body></tt:tt>"#;
        let cues = parse(doc);
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].text, "一行目\n二行目");
        assert!((cues[0].start - 1.5).abs() < 1e-9 && (cues[0].end - 3.0).abs() < 1e-9);
    }

    #[test]
    fn srt_and_vtt_still_parse() {
        assert_eq!(parse("1\n00:00:01,000 --> 00:00:02,000\nこんにちは\n").len(), 1);
        assert_eq!(parse("WEBVTT\n\n00:01.000 --> 00:02.000\nやあ\n").len(), 1);
    }
}
