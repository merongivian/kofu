//! Sentence mining: turn a subtitle line from the in-app player into a card,
//! keep the cards on disk, and export them for the companion flashcard app.
//!
//! Layout under the mining directory:
//!
//! ```text
//! mining/
//! ├── cards.json        # MiningStore
//! └── media/            # <card-id>.jpg / <card-id>.mp3
//! ```

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dictionary::{glossary_plain, Frequency, KanjiEntry, Pitch, TermGroup};


/// Audio padding around the line, so clips don't start mid-syllable.
const AUDIO_PAD_SECS: f64 = 0.25;
/// Clips longer than this are almost certainly bad timing, not a sentence.
const AUDIO_MAX_SECS: f64 = 30.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MinedCard {
    /// Unique, sortable id (milliseconds since the epoch, plus a suffix on collision).
    pub id: String,
    /// Unix seconds.
    pub created_at: u64,
    /// The sentence as shown on screen; editable afterwards.
    pub text: String,
    /// The raw ASS event text, when the track was ASS.
    #[serde(default)]
    pub ass_text: String,
    /// What the user picked in Kotoba (episode/release title).
    pub source_title: Option<String>,
    /// File name of the media; only set on cards mined by older versions.
    pub media_title: Option<String>,
    pub start: Option<f64>,
    pub end: Option<f64>,
    pub time_pos: f64,
    /// File name inside the media directory.
    pub image: Option<String>,
    /// File name inside the media directory.
    pub audio: Option<String>,
    /// Free-form note, filled in on the Mining page.
    #[serde(default)]
    pub note: String,
    /// The looked-up word this card is for (dictionary form), when mined
    /// from the dictionary popup. Sentence-only cards leave these empty.
    #[serde(default)]
    pub word: Option<String>,
    #[serde(default)]
    pub reading: Option<String>,
    /// Plain-text definition from the first dictionary.
    #[serde(default)]
    pub definition: Option<String>,
    #[serde(default)]
    pub dictionary: Option<String>,
    /// Everything every enabled dictionary knew about the word when mined.
    #[serde(default)]
    pub details: Option<WordDetails>,
    /// Where the mined word sits in `text`, in characters, as the dictionary
    /// popup matched it (study cards quiz exactly that span).
    /// Show, season and episode it came from (newer cards; older ones only
    /// have `source_title`).
    #[serde(default)]
    pub show: Option<ShowRef>,
    #[serde(default)]
    pub word_start: Option<usize>,
    #[serde(default)]
    pub word_length: Option<usize>,
    /// The second-subtitle line on screen when mined: the sentence's translation.
    #[serde(default)]
    pub translation: Option<String>,
    /// The word said by a native speaker (see `word_audio`): a file name
    /// inside the media directory, when there's a recording of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub word_audio: Option<String>,
    /// Spaced-repetition schedule (FSRS), set by the study screen. Absent
    /// until the card is studied for the first time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<Value>,
    /// Every answer given in the study screen, oldest first. FSRS uses it to
    /// fit its parameters to this user's memory (the review itself keeps only
    /// the latest state).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<CardReview>,
    /// When its fields were last changed by hand (Add / Edit), in Unix
    /// seconds; none: never edited since it was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<u64>,
}

/// One answer in a card's study history.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CardReview {
    /// When the answer was given, in Unix seconds.
    pub at: u64,
    /// 1 again, 2 hard, 3 good, 4 easy (as FSRS names them).
    pub rating: u8,
}

/// The full lookup for a mined word, so the flashcard app can show any of it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WordDetails {
    /// Deinflection chain from the subtitle form, e.g. ["past", "negative"].
    pub reasons: Vec<String>,
    /// One per dictionary entry, in the user's dictionary order.
    pub definitions: Vec<CardDefinition>,
    pub frequencies: Vec<Frequency>,
    pub pitches: Vec<Pitch>,
    pub kanji: Vec<KanjiEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CardDefinition {
    pub dictionary: String,
    /// Part-of-speech and usage tags ("v1", "vt", "uk"…).
    pub tags: Vec<String>,
    /// Meanings as plain text, senses joined with "; ".
    pub text: String,
    /// The dictionary's original Yomitan glossary (strings / structured content)
    /// for rich rendering.
    pub glossary: Value,
}

impl WordDetails {
    pub fn new(entry: TermGroup, kanji: Vec<KanjiEntry>) -> Self {
        Self {
            reasons: entry.reasons,
            definitions: entry
                .definitions
                .into_iter()
                .map(|d| CardDefinition {
                    text: glossary_plain(&d.glossary),
                    dictionary: d.dictionary,
                    tags: d.tags.into_iter().map(|t| t.name).collect(),
                    glossary: d.glossary,
                })
                .collect(),
            frequencies: entry.frequencies,
            pitches: entry.pitches,
            kanji,
        }
    }
}

/// The word picked in the dictionary popup.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TargetWord {
    pub word: String,
    pub reading: String,
    #[serde(default)]
    pub definition: String,
    #[serde(default)]
    pub dictionary: String,
    /// The popup's lookup entry for this word, sent by the frontend.
    #[serde(default)]
    pub entry: Option<TermGroup>,
    /// Filled by the backend from `entry` plus kanji lookups.
    #[serde(skip)]
    pub details: Option<WordDetails>,
    /// Where the popup matched the word in the line, in characters.
    #[serde(default)]
    pub start: Option<usize>,
    #[serde(default)]
    pub length: Option<usize>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct MiningStore {
    #[serde(default)]
    pub cards: Vec<MinedCard>,
    /// Decks made by hand, by name (listed even while they have no cards).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decks: Vec<String>,
}

impl MiningStore {
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Write-then-rename so a crash mid-save never truncates the deck.
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut MinedCard> {
        self.cards.iter_mut().find(|card| card.id == id)
    }

    /// Removes the card and returns it, so the caller can delete its media.
    pub fn remove(&mut self, id: &str) -> Option<MinedCard> {
        let index = self.cards.iter().position(|card| card.id == id)?;
        Some(self.cards.remove(index))
    }
}

fn now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

use crate::ffrun;

/// Card audio: mp3 on desktop. The iPad's ffmpeg has no mp3 encoder, so
/// there it's AAC in an .m4a (plays everywhere the cards are shown).
pub const AUDIO_EXTENSION: &str = if cfg!(target_os = "ios") { "m4a" } else { "mp3" };
const AUDIO_CODEC: [&str; 4] =
    if cfg!(target_os = "ios") { ["-c:a", "aac", "-b:a", "128k"] } else { ["-c:a", "libmp3lame", "-q:a", "4"] };

/// Unique, sortable card id; doubles as the media file stem.
fn new_card_id(media_dir: &Path, elapsed: Duration) -> String {
    let mut id = elapsed.as_millis().to_string();
    while media_dir.join(format!("{id}.jpg")).exists() || media_dir.join(format!("{id}.{AUDIO_EXTENSION}")).exists() {
        id.push('a');
    }
    id
}

/// A line picked in the in-app player. Times are on the video's timeline
/// (subtitle offset already applied).
#[derive(Debug, Clone, Deserialize)]
pub struct LineSelection {
    pub text: String,
    pub start: f64,
    pub end: f64,
    /// Playhead when mining; the screenshot is taken here.
    pub time: f64,
    #[serde(default)]
    pub target: Option<TargetWord>,
    /// The second subtitles shown with the line (its translation).
    #[serde(default)]
    pub translation: Option<String>,
    /// What was playing: show, season and episode (cards group by these).
    #[serde(default)]
    pub show: Option<ShowRef>,
}

/// The show (or movie) a card was mined from, as the player or streaming
/// site knew it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ShowRef {
    pub title: String,
    #[serde(default)]
    pub season: Option<u32>,
    #[serde(default)]
    pub episode: Option<u32>,
    #[serde(default)]
    pub episode_title: Option<String>,
    #[serde(default)]
    pub movie: bool,
    /// A song's card: the artist is the "show", the song its "episode";
    /// such cards have no picture of their own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub song: bool,
    /// A visual novel's card: the game is the "show"; its picture is the
    /// game's screen when mined.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub visual_novel: bool,
    /// A deck made by hand (Add deck): its cards are added by hand too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub custom: bool,
    /// The show's picture in the deck list (a song's artist photo): a file
    /// in the media directory, shared by its cards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    /// The episode's picture there (a song's album cover), likewise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode_picture: Option<String>,
}

/// Mine a line from the in-app player: screenshot and audio are cut straight
/// from the source with ffmpeg, so they're independent of the HLS transcode.
pub async fn mine_line(
    source: &str,
    video_index: usize,
    audio_index: Option<usize>,
    line: LineSelection,
    media_dir: &Path,
    source_title: Option<String>,
) -> Result<MineOutcome> {
    let text = line.text.trim().to_string();
    if text.is_empty() {
        bail!("no subtitle line to mine");
    }
    std::fs::create_dir_all(media_dir)?;
    let elapsed = now();
    let id = new_card_id(media_dir, elapsed);
    let mut warnings = Vec::new();

    let image_name = format!("{id}.jpg");
    let audio_name = format!("{id}.{AUDIO_EXTENSION}");
    let image_path = media_dir.join(&image_name);
    let audio_path = media_dir.join(&audio_name);
    let (image, audio) = tokio::join!(
        crate::media::screenshot(source, video_index, line.time, &image_path),
        extract_audio(source, audio_index.map(|i| i as u64), line.start, line.end, &audio_path),
    );
    let image = match image {
        Ok(()) => Some(image_name),
        Err(err) => {
            warnings.push(format!("screenshot: {err:#}"));
            None
        }
    };
    let audio = match audio {
        Ok(()) => Some(audio_name),
        Err(err) => {
            warnings.push(format!("audio: {err:#}"));
            None
        }
    };

    Ok(MineOutcome { card: card(id, elapsed, text, line, image, audio, source_title), warnings })
}

fn card(
    id: String,
    elapsed: Duration,
    text: String,
    line: LineSelection,
    image: Option<String>,
    audio: Option<String>,
    source_title: Option<String>,
) -> MinedCard {
    MinedCard {
        id,
        created_at: elapsed.as_secs(),
        text,
        ass_text: String::new(),
        source_title,
        media_title: None,
        start: Some(line.start),
        end: Some(line.end),
        time_pos: line.time,
        image,
        audio,
        note: String::new(),
        word: line.target.as_ref().map(|t| t.word.clone()),
        reading: line.target.as_ref().map(|t| t.reading.clone()).filter(|r| !r.is_empty()),
        definition: line.target.as_ref().map(|t| t.definition.clone()).filter(|d| !d.is_empty()),
        dictionary: line.target.as_ref().map(|t| t.dictionary.clone()).filter(|d| !d.is_empty()),
        word_start: line.target.as_ref().and_then(|t| t.start),
        word_length: line.target.as_ref().and_then(|t| t.length),
        translation: line.translation.filter(|t| !t.trim().is_empty()),
        word_audio: None,
        review: None,
        history: Vec::new(),
        modified_at: None,
        show: line.show,
        details: line.target.and_then(|t| t.details),
    }
}

/// A screenshot or audio clip captured outside Kotoba's player (a web page,
/// the browser extension): the file's bytes and its type ("jpg", "png",
/// "webm", "ogg", "mp3"…).
#[derive(Debug, Clone)]
pub struct Captured {
    pub bytes: Vec<u8>,
    pub extension: String,
}

/// Mine a line whose media was captured elsewhere (a streaming site's
/// player can't be cut with ffmpeg). Stored like player cards: the image as
/// .jpg, the audio as .mp3 (converted with ffmpeg when needed).
pub async fn mine_captured(
    line: LineSelection,
    image: Option<Captured>,
    audio: Option<Captured>,
    media_dir: &Path,
    source_title: Option<String>,
) -> Result<MineOutcome> {
    let text = line.text.trim().to_string();
    if text.is_empty() {
        bail!("no subtitle line to mine");
    }
    std::fs::create_dir_all(media_dir)?;
    let elapsed = now();
    let id = new_card_id(media_dir, elapsed);
    let mut warnings = Vec::new();

    let (image_saved, audio_saved) = tokio::join!(
        async {
            match image {
                Some(file) => store_as(file, media_dir, &id, "jpg").await.map(Some),
                None => Ok(None),
            }
        },
        async {
            match audio {
                Some(file) => store_as(file, media_dir, &id, AUDIO_EXTENSION).await.map(Some),
                None => Ok(None),
            }
        },
    );
    let image = image_saved.unwrap_or_else(|err| {
        warnings.push(format!("screenshot: {err:#}"));
        None
    });
    let audio = audio_saved.unwrap_or_else(|err| {
        warnings.push(format!("audio: {err:#}"));
        None
    });
    Ok(MineOutcome { card: card(id, elapsed, text, line, image, audio, source_title), warnings })
}

/// Write `file` as `<id>.<target>` in the media folder, converting it with
/// ffmpeg when it's another format. Returns the file name.
async fn store_as(file: Captured, media_dir: &Path, id: &str, target: &str) -> Result<String> {
    let name = format!("{id}.{target}");
    let path = media_dir.join(&name);
    let extension = file.extension.trim_start_matches('.').to_ascii_lowercase();
    let same = extension == target || (target == "jpg" && extension == "jpeg");
    if same {
        std::fs::write(&path, &file.bytes)?;
        return Ok(name);
    }
    if !extension.chars().all(|c| c.is_ascii_alphanumeric()) || extension.is_empty() {
        bail!("unknown file type {extension:?}");
    }
    let source = media_dir.join(format!("{id}.source.{extension}"));
    std::fs::write(&source, &file.bytes)?;
    let mut command = ffrun::ffmpeg();
    command.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"]).arg(&source);
    if target == AUDIO_EXTENSION {
        command.args(["-vn", "-ac", "2"]).args(AUDIO_CODEC);
    } else {
        command.args(["-frames:v", "1", "-q:v", "3"]);
    }
    let output = command.arg(&path).output().await;
    let _ = std::fs::remove_file(&source);
    let output = output.context("running ffmpeg")?;
    if !output.success {
        bail!("ffmpeg: {}", output.last_error());
    }
    Ok(name)
}

/// A card added or edited by hand (the Add and Edit screens), field by
/// field as the form shows them.
#[derive(Debug, Clone, Deserialize)]
pub struct CardFields {
    pub show: ShowRef,
    /// The front: the word (a sentence-only card has none).
    pub word: Option<String>,
    pub reading: Option<String>,
    pub definition: Option<String>,
    /// The sentence (a sentence-only card's front).
    pub text: String,
    pub translation: Option<String>,
    pub note: String,
    pub image: MediaEdit,
    pub audio: MediaEdit,
    pub word_audio: MediaEdit,
    /// The dictionary entry Autofill used (its first definition the one
    /// picked): saved as the card's details, as when mining. None: the
    /// details stay (unless the word changed).
    #[serde(default)]
    pub entry: Option<TermGroup>,
}

/// What happens to a card's picture or audio when it's saved.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum MediaEdit {
    Keep,
    Remove,
    /// A file picked on the device: its bytes and type ("jpg", "png", "m4a"…).
    File {
        #[serde(with = "base64_bytes")]
        bytes: Vec<u8>,
        extension: String,
    },
    /// A recording already fetched (a word's pronunciation): an MP3.
    Mp3 {
        #[serde(with = "base64_bytes")]
        bytes: Vec<u8>,
    },
}

mod base64_bytes {
    use base64::Engine;
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        // A data URL or plain base64.
        let data = text.split_once(',').map_or(text.as_str(), |(_, data)| data);
        base64::engine::general_purpose::STANDARD.decode(data.trim()).map_err(serde::de::Error::custom)
    }
}

/// A new card from the Add screen (no video time, no history).
pub fn new_card(media_dir: &Path) -> Result<MinedCard> {
    std::fs::create_dir_all(media_dir)?;
    let elapsed = now();
    Ok(MinedCard {
        id: new_card_id(media_dir, elapsed),
        created_at: elapsed.as_secs(),
        text: String::new(),
        ass_text: String::new(),
        source_title: None,
        media_title: None,
        start: None,
        end: None,
        time_pos: 0.0,
        image: None,
        audio: None,
        note: String::new(),
        word: None,
        reading: None,
        definition: None,
        dictionary: None,
        details: None,
        show: None,
        word_start: None,
        word_length: None,
        translation: None,
        word_audio: None,
        review: None,
        history: Vec::new(),
        modified_at: None,
    })
}

/// Fill `card` from the form. New pictures and audio get new file names
/// (so nothing shows a stale copy), and the files they replace are deleted.
pub async fn apply_fields(card: &mut MinedCard, fields: CardFields, media_dir: &Path) -> Result<()> {
    let clean = |value: Option<String>| value.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    card.modified_at = Some(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_default(),
    );
    let word = clean(fields.word);
    if word.is_none() && fields.text.trim().is_empty() {
        bail!("the card needs a front");
    }
    // Another word: what was looked up for the old one no longer fits.
    if word != card.word {
        card.details = None;
        card.word_start = None;
        card.word_length = None;
        card.dictionary = None;
    }
    card.word = word;
    card.reading = clean(fields.reading);
    card.definition = clean(fields.definition);
    card.text = fields.text.trim().to_string();
    card.translation = clean(fields.translation);
    card.note = fields.note.trim().to_string();
    card.show = Some(fields.show);

    let stamp = now().as_millis();
    let id = card.id.clone();
    card.image = edit_media(card.image.take(), fields.image, media_dir, &format!("{id}-{stamp}"), "jpg").await?;
    card.audio = edit_media(card.audio.take(), fields.audio, media_dir, &format!("{id}-{stamp}"), AUDIO_EXTENSION).await?;
    card.word_audio = edit_media(card.word_audio.take(), fields.word_audio, media_dir, &format!("{id}-{stamp}.word"), "mp3").await?;
    Ok(())
}

async fn edit_media(current: Option<String>, edit: MediaEdit, media_dir: &Path, stem: &str, target: &str) -> Result<Option<String>> {
    // A name no file has yet (two saves in the same millisecond).
    let mut stem = stem.to_string();
    while media_dir.join(format!("{stem}.{target}")).exists() {
        stem.push('a');
    }
    let stem = stem.as_str();
    let remove_current = || {
        if let Some(name) = &current {
            let _ = std::fs::remove_file(media_dir.join(name));
        }
    };
    match edit {
        MediaEdit::Keep => Ok(current),
        MediaEdit::Remove => {
            remove_current();
            Ok(None)
        }
        MediaEdit::File { bytes, extension } => {
            let name = store_as(Captured { bytes, extension }, media_dir, stem, target).await?;
            remove_current();
            Ok(Some(name))
        }
        MediaEdit::Mp3 { bytes } => {
            let name = format!("{stem}.mp3");
            std::fs::write(media_dir.join(&name), bytes)?;
            remove_current();
            Ok(Some(name))
        }
    }
}

/// Result of a mining attempt. Missing media is reported, not fatal: a card
/// with just the sentence is still worth keeping.
#[derive(Debug, Clone, Serialize)]
pub struct MineOutcome {
    pub card: MinedCard,
    pub warnings: Vec<String>,
}

/// Cut `[start, end]` (padded) out of `source` into an mp3. `source` is the
/// local HTTP stream for torrents, so the bytes around the playhead are
/// already downloaded and ffmpeg only range-requests what it needs.
pub async fn extract_audio(
    source: &str,
    stream_index: Option<u64>,
    start: f64,
    end: f64,
    output: &Path,
) -> Result<()> {
    let from = (start - AUDIO_PAD_SECS).max(0.0);
    let duration = (end + AUDIO_PAD_SECS) - from;
    if !(duration > 0.0 && duration <= AUDIO_MAX_SECS) {
        bail!("implausible line length {duration:.1}s");
    }

    let mut command = ffrun::ffmpeg();
    command
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(["-ss", &format!("{from:.3}")])
        .arg("-i")
        .arg(source)
        .args(["-t", &format!("{duration:.3}")])
        .arg("-map")
        .arg(stream_index.map_or_else(|| "0:a:0".to_string(), |index| format!("0:{index}")))
        .args(["-vn", "-sn", "-ac", "2"])
        .args(AUDIO_CODEC)
        .arg(output);
    let result = tokio::time::timeout(Duration::from_secs(30), command.output())
        .await
        .map_err(|_| anyhow!("ffmpeg timed out"))??;

    if !result.success || !output.exists() {
        let _ = std::fs::remove_file(output);
        bail!("ffmpeg failed: {}", result.last_error());
    }
    Ok(())
}

/// Guard for file names that come back from the frontend.
pub fn is_safe_media_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn captured_media_becomes_a_card() {
        let dir = std::env::temp_dir().join(format!("kotoba-mine-test-{}", std::process::id()));
        let line = LineSelection {
            text: " 今日はいい天気 ".into(),
            start: 1.0,
            end: 2.5,
            time: 1.5,
            target: None,
            translation: Some("Nice weather today".into()),
            show: None,
        };
        let image = Captured { bytes: b"jpeg bytes".to_vec(), extension: "jpeg".into() };
        let audio = Captured { bytes: b"x".to_vec(), extension: "../evil".into() };
        let outcome = mine_captured(line, Some(image), Some(audio), &dir, Some("Show S01E01".into())).await.unwrap();
        let card = &outcome.card;
        assert_eq!(card.text, "今日はいい天気");
        assert_eq!(card.translation.as_deref(), Some("Nice weather today"));
        let image = card.image.as_deref().unwrap();
        assert!(image.ends_with(".jpg") && is_safe_media_name(image));
        assert_eq!(std::fs::read(dir.join(image)).unwrap(), b"jpeg bytes");
        // A bad file type: no audio, a warning, the card still made.
        assert!(card.audio.is_none());
        assert_eq!(outcome.warnings.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn cards_added_and_edited_by_hand() {
        let dir = std::env::temp_dir().join(format!("kotoba-edit-test-{}", std::process::id()));
        let show = ShowRef { title: "My deck".into(), movie: true, custom: true, ..Default::default() };
        let fields = |word: &str, image: MediaEdit, word_audio: MediaEdit| CardFields {
            show: show.clone(),
            word: Some(word.into()),
            reading: Some(" たべる ".into()),
            definition: Some("to eat".into()),
            text: String::new(),
            translation: Some("".into()),
            note: String::new(),
            image,
            audio: MediaEdit::Keep,
            word_audio,
            entry: None,
        };
        let mut card = new_card(&dir).unwrap();
        let image = MediaEdit::File { bytes: b"jpeg".to_vec(), extension: "jpg".into() };
        let audio = MediaEdit::Mp3 { bytes: b"mp3".to_vec() };
        apply_fields(&mut card, fields("食べる", image, audio), &dir).await.unwrap();
        assert_eq!(card.word.as_deref(), Some("食べる"));
        assert_eq!(card.reading.as_deref(), Some("たべる"));
        assert_eq!(card.translation, None);
        assert!(card.show.as_ref().unwrap().custom);
        let first_image = card.image.clone().unwrap();
        assert!(is_safe_media_name(&first_image) && dir.join(&first_image).exists());
        assert!(card.word_audio.as_deref().unwrap().ends_with(".word.mp3"));

        // Edited: a new picture replaces the old file; the pronunciation removed.
        let image = MediaEdit::File { bytes: b"jpeg2".to_vec(), extension: "jpeg".into() };
        apply_fields(&mut card, fields("飲む", image, MediaEdit::Remove), &dir).await.unwrap();
        let second_image = card.image.clone().unwrap();
        assert_ne!(first_image, second_image);
        assert!(!dir.join(&first_image).exists());
        assert_eq!(std::fs::read(dir.join(&second_image)).unwrap(), b"jpeg2");
        assert_eq!(card.word_audio, None);

        // No front: refused.
        let mut empty = fields("", MediaEdit::Keep, MediaEdit::Keep);
        empty.word = None;
        assert!(apply_fields(&mut card, empty, &dir).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn media_bytes_from_a_data_url() {
        let edit: MediaEdit = serde_json::from_str(r#"{"kind":"mp3","bytes":"data:audio/mpeg;base64,aGk="}"#).unwrap();
        assert!(matches!(edit, MediaEdit::Mp3 { bytes } if bytes == b"hi"));
    }
}
