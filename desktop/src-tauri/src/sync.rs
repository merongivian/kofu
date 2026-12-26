//! Cards shared between devices through a folder (iCloud Drive, or any
//! folder app), with no server. Each device writes only its own log
//! (`devices/<name>-<id>.jsonl`), so the folder app never sees two devices
//! change one file (no "conflicted copies"); each reads every log and
//! merges:
//! - card fields: the latest change wins; a delete wins over older changes;
//! - answers (Again / Hard / Good / Easy): all kept, from every device; the
//!   page replays them in time order for the schedule (`reschedule`);
//! - decks made by hand: added / removed, the latest wins;
//! - the study plan (`deckPlan.ts`: the deck studied now, when each deck was
//!   made): the latest wins.
//! Pictures and sounds are copied to `media/` (their names are unique).
//!
//! What changed here is found by comparing the cards with how they were
//! after the last sync (`base.json`), so every way of changing a card is
//! caught without each one logging itself.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};

use jp_tv_core::mining::{is_safe_media_name, CardReview, MinedCard, MiningStore};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// This device's sync settings (in the app's data, not the folder).
#[derive(Default, Serialize, Deserialize)]
pub struct Config {
    /// iOS: the picked folder (a security-scoped bookmark, base64).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bookmark: Option<String>,
    /// Elsewhere (the Mac, later): the folder's path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The picked folder's name, to show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// This device in the folder: "iPhone-3fa2" (its log's name).
    #[serde(default)]
    pub device: String,
    /// Unix seconds of the last sync that went through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<u64>,
}

/// The deck studied now (or last, of one's own), as `deckPlan.ts` keeps it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Stamped {
    pub key: String,
    #[serde(default)]
    pub own: bool,
    /// When it was chosen, in milliseconds.
    pub at: u64,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    #[serde(default)]
    pub active: Option<Stamped>,
    #[serde(default, rename = "lastOwn")]
    pub last_own: Option<Stamped>,
    /// The deck last opened by hand, and the one last studied in.
    #[serde(default)]
    pub opened: Option<Stamped>,
    #[serde(default)]
    pub studied: Option<Stamped>,
    /// When each hand-made deck was made (path in lower case → ms).
    #[serde(default)]
    pub created: BTreeMap<String, u64>,
}

impl Plan {
    fn merge(&mut self, other: &Plan) {
        let newer = |mine: &mut Option<Stamped>, theirs: &Option<Stamped>| {
            if let Some(theirs) = theirs {
                if mine.as_ref().is_none_or(|m| theirs.at > m.at) {
                    *mine = Some(theirs.clone());
                }
            }
        };
        newer(&mut self.active, &other.active);
        newer(&mut self.last_own, &other.last_own);
        newer(&mut self.opened, &other.opened);
        newer(&mut self.studied, &other.studied);
        for (path, at) in &other.created {
            let entry = self.created.entry(path.clone()).or_insert(*at);
            *entry = (*entry).min(*at);
        }
    }
}

/// One line of a device's log.
#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Op {
    /// A card added or changed: all its fields but its schedule and answers.
    Card { at: u64, card: Value },
    Delete { at: u64, id: String },
    /// An answer given to a card (`at` in Unix seconds, as in its history).
    Review { id: String, at: u64, rating: u8 },
    DeckAdd { at: u64, path: String },
    DeckRemove { at: u64, path: String },
    Plan { at: u64, plan: Plan },
}

/// The cards as they were after the last sync.
#[derive(Default, Serialize, Deserialize)]
pub struct Base {
    #[serde(default)]
    cards: HashMap<String, Value>,
    #[serde(default)]
    history: HashMap<String, BTreeSet<(u64, u8)>>,
    #[serde(default)]
    decks: Vec<String>,
    #[serde(default)]
    plan: Plan,
}

/// A card whose answers came from another device: its schedule to work out
/// again from them (`reviewSync` in the page).
#[derive(Serialize)]
pub struct Reschedule {
    pub id: String,
    /// Every answer, oldest first.
    pub history: Vec<CardReview>,
    /// Those this device didn't have.
    pub added: Vec<CardReview>,
    /// Its schedule here (none: new to this device).
    pub review: Option<Value>,
}

#[derive(Serialize)]
pub struct Outcome {
    /// Changes sent and received (cards, answers, decks).
    pub sent: usize,
    pub received: usize,
    pub reschedule: Vec<Reschedule>,
    pub plan: Plan,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// A card's fields to compare and share: all but its schedule and answers.
fn fields(card: &MinedCard) -> Value {
    let mut value = serde_json::to_value(card).unwrap_or(Value::Null);
    if let Some(map) = value.as_object_mut() {
        map.remove("review");
        map.remove("history");
    }
    value
}

fn media_names(card: &MinedCard) -> impl Iterator<Item = &String> {
    [&card.image, &card.audio, &card.word_audio]
        .into_iter()
        .flatten()
        .filter(|name| is_safe_media_name(name))
}

/// The folder Kofu uses: the picked one if it's named "Kofu", else a
/// "Kofu" folder inside it.
pub fn root_of(picked: &Path) -> PathBuf {
    if picked.file_name().is_some_and(|name| name.eq_ignore_ascii_case("Kofu")) {
        picked.to_path_buf()
    } else {
        picked.join("Kofu")
    }
}

/// Send this device's changes, take everyone's, merge them into `store`.
pub fn run(
    store: &mut MiningStore,
    media_dir: &Path,
    root: &Path,
    device: &str,
    base: &mut Base,
    plan: Plan,
) -> anyhow::Result<Outcome> {
    let devices = root.join("devices");
    let shared_media = root.join("media");
    std::fs::create_dir_all(&devices)?;
    std::fs::create_dir_all(&shared_media)?;

    // 1. What changed here since the last sync, to this device's log.
    let at = now_ms();
    let mut ops = Vec::new();
    for card in &store.cards {
        let now = fields(card);
        if base.cards.get(&card.id) != Some(&now) {
            ops.push(Op::Card { at, card: now });
            // Its pictures and sounds, for the other devices.
            for name in media_names(card) {
                let shared = shared_media.join(name);
                let local = media_dir.join(name);
                if !shared.exists() && local.exists() {
                    let _ = std::fs::copy(&local, &shared);
                }
            }
        }
        let known = base.history.get(&card.id);
        for answer in &card.history {
            if !known.is_some_and(|k| k.contains(&(answer.at, answer.rating))) {
                ops.push(Op::Review { id: card.id.clone(), at: answer.at, rating: answer.rating });
            }
        }
    }
    for id in base.cards.keys() {
        if !store.cards.iter().any(|card| &card.id == id) {
            ops.push(Op::Delete { at, id: id.clone() });
        }
    }
    for path in &store.decks {
        if !base.decks.contains(path) {
            ops.push(Op::DeckAdd { at, path: path.clone() });
        }
    }
    for path in &base.decks {
        if !store.decks.contains(path) {
            ops.push(Op::DeckRemove { at, path: path.clone() });
        }
    }
    if plan != base.plan {
        ops.push(Op::Plan { at, plan: plan.clone() });
    }
    let sent = ops.len();
    if !ops.is_empty() {
        let mut text = String::new();
        for op in &ops {
            text.push_str(&serde_json::to_string(op)?);
            text.push('\n');
        }
        let mut log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(devices.join(format!("{device}.jsonl")))?;
        log.write_all(text.as_bytes())?;
    }

    // 2. Every device's log (this one's too), folded together.
    let mut cards: HashMap<String, (u64, Value)> = HashMap::new();
    let mut deleted: HashMap<String, u64> = HashMap::new();
    let mut history: HashMap<String, BTreeSet<(u64, u8)>> = HashMap::new();
    // Path → (when, added, order in the logs).
    let mut decks: HashMap<String, (u64, bool, usize)> = HashMap::new();
    let mut order = 0;
    let mut merged_plan = plan;
    for entry in std::fs::read_dir(&devices)?.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "jsonl") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        for line in text.lines() {
            let Ok(op) = serde_json::from_str::<Op>(line) else { continue };
            match op {
                Op::Card { at, card } => {
                    let Some(id) = card.get("id").and_then(Value::as_str).map(str::to_string) else { continue };
                    if cards.get(&id).is_none_or(|(seen, _)| at >= *seen) {
                        cards.insert(id, (at, card));
                    }
                }
                Op::Delete { at, id } => {
                    let entry = deleted.entry(id).or_insert(at);
                    *entry = (*entry).max(at);
                }
                Op::Review { id, at, rating } => {
                    history.entry(id).or_default().insert((at, rating));
                }
                Op::DeckAdd { at, path } => {
                    order += 1;
                    deck_change(&mut decks, path, at, true, order)
                }
                Op::DeckRemove { at, path } => deck_change(&mut decks, path, at, false, 0),
                Op::Plan { plan, .. } => merged_plan.merge(&plan),
            }
        }
    }

    // 3. The merged cards, keeping this device's schedules.
    let mut local: HashMap<String, MinedCard> = store.cards.drain(..).map(|card| (card.id.clone(), card)).collect();
    let mut received = 0;
    let mut reschedule = Vec::new();
    let mut merged = Vec::new();
    for (id, (at, value)) in cards {
        if deleted.get(&id).is_some_and(|gone| *gone >= at) {
            if local.remove(&id).is_some() {
                received += 1;
            }
            continue;
        }
        let mine = local.remove(&id);
        let Ok(mut card) = serde_json::from_value::<MinedCard>(value) else {
            if let Some(mine) = mine {
                merged.push(mine);
            }
            continue;
        };
        let answers = history.remove(&id).unwrap_or_default();
        let had: BTreeSet<(u64, u8)> = mine
            .as_ref()
            .map(|m| m.history.iter().map(|a| (a.at, a.rating)).collect())
            .unwrap_or_default();
        if mine.as_ref().is_none_or(|m| fields(m) != fields(&card)) {
            received += 1;
        }
        card.review = mine.and_then(|m| m.review);
        card.history = answers.iter().map(|&(at, rating)| CardReview { at, rating }).collect();
        let added: Vec<CardReview> =
            answers.difference(&had).map(|&(at, rating)| CardReview { at, rating }).collect();
        if !added.is_empty() {
            received += added.len();
            reschedule.push(Reschedule {
                id: card.id.clone(),
                history: card.history.clone(),
                added,
                review: card.review.clone(),
            });
        }
        merged.push(card);
    }
    // Cards no log has (shouldn't happen: they were just logged).
    merged.extend(local.into_values());
    merged.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.id.cmp(&b.id)));
    store.cards = merged;

    let mut deck_list: Vec<String> = store.decks.iter().filter(|p| decks.get(*p).is_none_or(|(_, on, _)| *on)).cloned().collect();
    let mut added_decks: Vec<(u64, usize, String)> = decks
        .into_iter()
        .filter(|(path, (_, on, _))| *on && !deck_list.contains(path))
        .map(|(path, (at, _, order))| (at, order, path))
        .collect();
    added_decks.sort();
    received += added_decks.len() + store.decks.len().saturating_sub(deck_list.len());
    deck_list.extend(added_decks.into_iter().map(|(_, _, path)| path));
    store.decks = deck_list;

    // 4. Pictures and sounds from the other devices (those iCloud has
    // brought down; the rest on a later sync).
    std::fs::create_dir_all(media_dir)?;
    for card in &store.cards {
        for name in media_names(card) {
            let local = media_dir.join(name);
            let shared = shared_media.join(name);
            if !local.exists() && shared.exists() {
                let _ = std::fs::copy(&shared, &local);
            }
        }
    }

    // 5. How things are now, for the next comparison.
    base.cards = store.cards.iter().map(|card| (card.id.clone(), fields(card))).collect();
    base.history = store
        .cards
        .iter()
        .map(|card| (card.id.clone(), card.history.iter().map(|a| (a.at, a.rating)).collect()))
        .collect();
    base.decks = store.decks.clone();
    base.plan = merged_plan.clone();

    Ok(Outcome { sent, received, reschedule, plan: merged_plan })
}

/// A deck added or removed, unless a later change is known.
fn deck_change(decks: &mut HashMap<String, (u64, bool, usize)>, path: String, at: u64, on: bool, order: usize) {
    if decks.get(&path).is_none_or(|(seen, _, _)| at >= *seen) {
        decks.insert(path, (at, on, order));
    }
}

pub fn load<T: Default + for<'de> Deserialize<'de>>(path: &Path) -> T {
    std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

pub fn save<T: Serialize>(path: &Path, value: &T) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec(value)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: &str, front: &str) -> MinedCard {
        serde_json::from_value(serde_json::json!({
            "id": id, "created_at": 1, "text": front, "ass_text": "", "time_pos": 0.0, "note": ""
        }))
        .unwrap()
    }

    struct Device {
        store: MiningStore,
        base: Base,
        media: PathBuf,
        name: &'static str,
    }

    impl Device {
        fn new(dir: &Path, name: &'static str) -> Self {
            let media = dir.join(name).join("media");
            std::fs::create_dir_all(&media).unwrap();
            Self { store: MiningStore::default(), base: Base::default(), media, name }
        }
        fn sync(&mut self, root: &Path) -> Outcome {
            run(&mut self.store, &self.media, root, self.name, &mut self.base, Plan::default()).unwrap()
        }
        fn fronts(&self) -> Vec<String> {
            let mut out: Vec<String> = self.store.cards.iter().map(|c| c.text.clone()).collect();
            out.sort();
            out
        }
    }

    #[test]
    fn two_devices_merge() {
        let dir = std::env::temp_dir().join(format!("kofu-sync-test-{}", now_ms()));
        let root = dir.join("Kofu");
        let mut phone = Device::new(&dir, "iPhone-1");
        let mut pad = Device::new(&dir, "iPad-2");

        phone.store.cards.push(card("a", "犬"));
        phone.store.decks.push("Test".into());
        std::fs::write(phone.media.join("a.jpg"), b"img").unwrap();
        phone.store.cards[0].image = Some("a.jpg".into());
        pad.store.cards.push(card("b", "猫"));
        phone.sync(&root);
        pad.sync(&root);
        phone.sync(&root);
        assert_eq!(phone.fronts(), ["犬", "猫"]);
        assert_eq!(pad.fronts(), ["犬", "猫"]);
        assert_eq!(pad.store.decks, ["Test"]);
        assert!(pad.media.join("a.jpg").exists(), "picture copied over");

        // An answer on the iPad reaches the iPhone, to be rescheduled there.
        pad.store.get_mut("a").unwrap().history.push(CardReview { at: 100, rating: 3 });
        pad.sync(&root);
        let out = phone.sync(&root);
        assert_eq!(out.reschedule.len(), 1);
        assert_eq!(out.reschedule[0].id, "a");
        assert_eq!(phone.store.get_mut("a").unwrap().history.len(), 1);
        // Nothing new: nothing sent back, nothing to reschedule.
        let again = phone.sync(&root);
        assert_eq!((again.sent, again.reschedule.len()), (0, 0));

        // An edit on one side, a delete on the other.
        phone.store.get_mut("b").unwrap().text = "ねこ".into();
        phone.sync(&root);
        pad.store.remove("a");
        pad.store.decks.clear();
        pad.sync(&root);
        phone.sync(&root);
        pad.sync(&root);
        assert_eq!(phone.fronts(), ["ねこ"]);
        assert_eq!(pad.fronts(), ["ねこ"]);
        assert!(phone.store.decks.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod real_cards {
    use super::*;

    /// KOFU_CARDS=<cards.json>: one device syncing alone keeps them as
    /// they are; a second device gets them all.
    #[test]
    fn real_cards_round_trip() {
        let Ok(path) = std::env::var("KOFU_CARDS") else { return };
        let original = MiningStore::load(Path::new(&path));
        let before = serde_json::to_value(&original).unwrap();
        let dir = std::env::temp_dir().join(format!("kofu-real-{}", now_ms()));
        let mut store = MiningStore::load(Path::new(&path));
        let mut base = Base::default();
        let out = run(&mut store, &dir.join("media"), &dir.join("Kofu"), "iPhone-1", &mut base, Plan::default()).unwrap();
        assert_eq!(out.reschedule.len(), 0);
        let mut sorted = before.clone();
        sorted["cards"].as_array_mut().unwrap().sort_by_key(|c| (c["created_at"].as_u64(), c["id"].as_str().map(str::to_string)));
        assert_eq!(serde_json::to_value(&store).unwrap(), sorted, "unchanged");
        let mut other = MiningStore::default();
        let out = run(&mut other, &dir.join("media2"), &dir.join("Kofu"), "iPad-2", &mut Base::default(), Plan::default()).unwrap();
        assert_eq!(other.cards.len(), original.cards.len());
        assert_eq!(other.decks, original.decks);
        // Their schedules come from the answers (the page works them out).
        println!("sent {} received {} reschedule {}", out.sent, out.received, out.reschedule.len());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
