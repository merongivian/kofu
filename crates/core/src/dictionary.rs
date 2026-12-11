//! Yomitan-format dictionaries (JMdict, Jitendex, frequency lists, pitch
//! accent, KANJIDIC…) imported into SQLite, plus Yomitan-style lookup:
//! longest match from the hovered character, with deinflection.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::deinflect::{self, rules_from_tags};

const MAX_SCAN_CHARS: usize = 24;
const MAX_GROUPS: usize = 12;

#[derive(Debug, Clone, Serialize)]
pub struct DictionaryInfo {
    pub id: i64,
    pub title: String,
    pub revision: String,
    pub author: Option<String>,
    pub url: Option<String>,
    pub description: Option<String>,
    pub attribution: Option<String>,
    pub terms: i64,
    pub meta: i64,
    pub kanji: i64,
    /// Words with furigana (JmdictFurigana).
    pub furigana: i64,
    /// Frequency entries (`meta` also counts pitch accent and the like).
    pub frequency: i64,
    pub priority: i64,
    pub enabled: bool,
    /// Where it was downloaded from, so the catalog can show it as installed.
    pub source_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tag {
    pub name: String,
    pub category: String,
    pub notes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Definition {
    pub dictionary: String,
    pub dictionary_id: i64,
    pub tags: Vec<Tag>,
    /// Raw Yomitan glossary array: strings or structured-content objects.
    pub glossary: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Frequency {
    pub dictionary: String,
    pub display: String,
    pub value: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pitch {
    pub dictionary: String,
    pub reading: String,
    /// Downstep mora positions (0 = heiban).
    pub positions: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TermGroup {
    pub expression: String,
    pub reading: String,
    /// The part of the subtitle this entry matched.
    pub source: String,
    pub source_len: usize,
    /// Deinflection chain, outermost first ("past", "negative"…).
    pub reasons: Vec<String>,
    #[serde(skip)]
    by_expression: bool,
    pub definitions: Vec<Definition>,
    pub frequencies: Vec<Frequency>,
    pub pitches: Vec<Pitch>,
}

/// A word of a sentence with its dictionary entry (see `sentence_words`).
#[derive(Debug, Clone, Serialize)]
pub struct SentenceWord {
    /// As written in the sentence.
    pub source: String,
    /// Dictionary form.
    pub expression: String,
    pub reading: String,
    /// How it's inflected ("-tai", "past"…), outermost first.
    pub reasons: Vec<String>,
    /// Its first senses, plain text.
    pub meanings: Vec<String>,
    pub dictionary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KanjiEntry {
    pub character: String,
    pub dictionary: String,
    pub onyomi: String,
    pub kunyomi: String,
    pub meanings: Vec<String>,
    pub frequencies: Vec<Frequency>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct LookupResult {
    pub groups: Vec<TermGroup>,
    pub kanji: Vec<KanjiEntry>,
}

pub struct DictionaryStore {
    conn: Mutex<Connection>,
    path: PathBuf,
    /// zstd dictionaries per installed dictionary, for glossary decompression.
    decoders: Mutex<HashMap<i64, Option<Vec<u8>>>>,
}

impl DictionaryStore {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        // Must precede table creation to take effect on a new database.
        conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL;")?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS dictionaries (
                 id INTEGER PRIMARY KEY, title TEXT NOT NULL UNIQUE, revision TEXT,
                 author TEXT, url TEXT, description TEXT, attribution TEXT,
                 terms INTEGER DEFAULT 0, meta INTEGER DEFAULT 0, kanji INTEGER DEFAULT 0,
                 priority INTEGER NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
                 source_url TEXT, imported_at INTEGER, complete INTEGER NOT NULL DEFAULT 0,
                 zdict BLOB);
             CREATE TABLE IF NOT EXISTS terms (
                 dict INTEGER NOT NULL, expression TEXT NOT NULL, reading TEXT NOT NULL,
                 def_tags TEXT, rules TEXT, score INTEGER, glossary BLOB, sequence INTEGER,
                 term_tags TEXT);
             CREATE INDEX IF NOT EXISTS terms_expression ON terms(expression);
             CREATE INDEX IF NOT EXISTS terms_reading ON terms(reading);
             CREATE TABLE IF NOT EXISTS term_meta (
                 dict INTEGER NOT NULL, expression TEXT NOT NULL, mode TEXT NOT NULL, data TEXT);
             CREATE INDEX IF NOT EXISTS term_meta_expression ON term_meta(expression);
             CREATE TABLE IF NOT EXISTS kanji (
                 dict INTEGER NOT NULL, character TEXT NOT NULL, onyomi TEXT, kunyomi TEXT,
                 tags TEXT, meanings TEXT);
             CREATE INDEX IF NOT EXISTS kanji_character ON kanji(character);
             CREATE TABLE IF NOT EXISTS kanji_meta (
                 dict INTEGER NOT NULL, character TEXT NOT NULL, mode TEXT NOT NULL, data TEXT);
             CREATE INDEX IF NOT EXISTS kanji_meta_character ON kanji_meta(character);
             CREATE TABLE IF NOT EXISTS tags (
                 dict INTEGER NOT NULL, name TEXT NOT NULL, category TEXT, notes TEXT);
             CREATE INDEX IF NOT EXISTS tags_name ON tags(dict, name);
             CREATE TABLE IF NOT EXISTS furigana (
                 dict INTEGER NOT NULL, text TEXT NOT NULL, reading TEXT NOT NULL, parts TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS furigana_text ON furigana(text);",
        )?;
        // Older databases: the furigana count column (JmdictFurigana).
        let has_furigana_count = conn
            .prepare("SELECT 1 FROM pragma_table_info('dictionaries') WHERE name = 'furigana'")?
            .exists([])?;
        if !has_furigana_count {
            // JmdictFurigana installed before the column existed kept its
            // count as `terms`: move it, so it isn't taken for a word dictionary.
            conn.execute_batch(
                "ALTER TABLE dictionaries ADD COLUMN furigana INTEGER NOT NULL DEFAULT 0;
                 UPDATE dictionaries SET furigana = terms, terms = 0
                  WHERE id IN (SELECT DISTINCT dict FROM furigana);",
            )?;
        }
        // Older databases: the frequency count column, counted once.
        let has_frequency_count = conn
            .prepare("SELECT 1 FROM pragma_table_info('dictionaries') WHERE name = 'frequency'")?
            .exists([])?;
        if !has_frequency_count {
            conn.execute_batch(
                "ALTER TABLE dictionaries ADD COLUMN frequency INTEGER NOT NULL DEFAULT 0;
                 UPDATE dictionaries SET frequency =
                     (SELECT COUNT(*) FROM term_meta WHERE term_meta.dict = dictionaries.id AND mode = 'freq');",
            )?;
        }
        // Imports interrupted by a crash leave half a dictionary behind.
        let broken: Vec<i64> = conn
            .prepare("SELECT id FROM dictionaries WHERE complete = 0")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for id in broken {
            delete_rows(&conn, id)?;
        }
        Ok(Self { conn: Mutex::new(conn), path: path.to_path_buf(), decoders: Mutex::new(HashMap::new()) })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn list(&self) -> Result<Vec<DictionaryInfo>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, title, revision, author, url, description, attribution, terms, meta,
                    kanji, priority, enabled, source_url, furigana, frequency
             FROM dictionaries WHERE complete = 1 ORDER BY priority",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(DictionaryInfo {
                id: row.get(0)?,
                title: row.get(1)?,
                revision: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                author: row.get(3)?,
                url: row.get(4)?,
                description: row.get(5)?,
                attribution: row.get(6)?,
                terms: row.get(7)?,
                meta: row.get(8)?,
                kanji: row.get(9)?,
                priority: row.get(10)?,
                enabled: row.get::<_, i64>(11)? != 0,
                source_url: row.get(12)?,
                furigana: row.get(13)?,
                frequency: row.get(14)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_enabled(&self, id: i64, enabled: bool) -> Result<()> {
        self.lock()
            .execute("UPDATE dictionaries SET enabled = ?1 WHERE id = ?2", params![enabled as i64, id])?;
        Ok(())
    }

    /// Swap priority with the neighbour above (-1) or below (+1).
    pub fn move_by(&self, id: i64, direction: i64) -> Result<()> {
        let list = self.list()?;
        let Some(index) = list.iter().position(|d| d.id == id) else {
            bail!("dictionary not found");
        };
        let target = index as i64 + direction.signum();
        if target < 0 || target as usize >= list.len() {
            return Ok(());
        }
        let other = &list[target as usize];
        let conn = self.lock();
        conn.execute("UPDATE dictionaries SET priority = ?1 WHERE id = ?2", params![other.priority, id])?;
        conn.execute(
            "UPDATE dictionaries SET priority = ?1 WHERE id = ?2",
            params![list[index].priority, other.id],
        )?;
        Ok(())
    }

    pub fn delete(&self, id: i64) -> Result<()> {
        let conn = self.lock();
        delete_rows(&conn, id)?;
        // Hand the freed pages back to the filesystem.
        conn.execute_batch("PRAGMA incremental_vacuum; PRAGMA wal_checkpoint(TRUNCATE);")?;
        self.decoders.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
        Ok(())
    }

    fn decoder_dict(&self, conn: &Connection, id: i64) -> Result<Option<Vec<u8>>> {
        let mut cache = self.decoders.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(found) = cache.get(&id) {
            return Ok(found.clone());
        }
        let dict: Option<Vec<u8>> =
            conn.query_row("SELECT zdict FROM dictionaries WHERE id = ?1", [id], |r| r.get(0))?;
        cache.insert(id, dict.clone());
        Ok(dict)
    }

    /// Import a Yomitan dictionary zip. `progress` gets 0.0..=1.0.
    pub fn import_zip(
        &self,
        zip_path: &Path,
        source_url: Option<&str>,
        mut progress: impl FnMut(f32),
    ) -> Result<DictionaryInfo> {
        let file = std::fs::File::open(zip_path)?;
        let mut archive = zip::ZipArchive::new(file).context("not a valid zip file")?;

        // JmdictFurigana: not a Yomitan dictionary, a single JSON list.
        let names: Vec<String> = (0..archive.len())
            .filter_map(|i| archive.by_index(i).ok().and_then(|f| f.name().ok().map(|n| n.to_string())))
            .collect();
        if !names.iter().any(|n| n.rsplit('/').next() == Some("index.json")) {
            if let Some(name) = names.iter().find(|n| n.ends_with("Furigana.json")) {
                return self.import_furigana(&mut archive, &name.clone(), source_url, progress);
            }
        }

        let index: Value = serde_json::from_slice(&read_entry(&mut archive, "index.json")?)
            .context("index.json is not valid JSON — is this a Yomitan dictionary?")?;
        let title = index["title"]
            .as_str()
            .ok_or_else(|| anyhow!("index.json has no title — is this a Yomitan dictionary?"))?
            .to_string();
        let format = index["format"].as_i64().or_else(|| index["version"].as_i64()).unwrap_or(3);

        let mut banks: Vec<String> = (0..archive.len())
            .filter_map(|i| archive.by_index(i).ok().and_then(|f| f.name().ok().map(|n| n.to_string())))
            .filter(|name| {
                let base = name.rsplit('/').next().unwrap_or(name);
                base.ends_with(".json")
                    && ["term_bank_", "term_meta_bank_", "kanji_bank_", "kanji_meta_bank_", "tag_bank_"]
                        .iter()
                        .any(|prefix| base.starts_with(prefix))
            })
            .collect();
        banks.sort();
        if !banks.iter().any(|b| !b.contains("tag_bank_")) {
            bail!("{title} contains no term, frequency or kanji data");
        }

        let id = {
            let conn = self.lock();
            let exists: Option<i64> = conn
                .query_row("SELECT id FROM dictionaries WHERE title = ?1", [&title], |r| r.get(0))
                .optional()?;
            if exists.is_some() {
                bail!("“{title}” is already installed — remove it first to reinstall");
            }
            let priority: i64 =
                conn.query_row("SELECT COALESCE(MAX(priority), 0) + 1 FROM dictionaries", [], |r| r.get(0))?;
            let text = |key: &str| index[key].as_str().map(str::to_string);
            conn.execute(
                "INSERT INTO dictionaries (title, revision, author, url, description, attribution,
                     priority, enabled, source_url, imported_at, complete)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8, ?9, 0)",
                params![
                    title,
                    text("revision"),
                    text("author"),
                    text("url"),
                    text("description"),
                    text("attribution"),
                    priority,
                    source_url,
                    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64,
                ],
            )?;
            conn.last_insert_rowid()
        };

        let result = (|| -> Result<()> {
            let zdict = train_glossary_dictionary(&mut archive, &banks, format);
            self.lock()
                .execute("UPDATE dictionaries SET zdict = ?1 WHERE id = ?2", params![zdict, id])?;
            let mut compressor = match &zdict {
                Some(dict) => zstd::bulk::Compressor::with_dictionary(9, dict)?,
                None => zstd::bulk::Compressor::new(9)?,
            };
            let (mut terms, mut meta, mut kanji) = (0i64, 0i64, 0i64);
            for (done, name) in banks.iter().enumerate() {
                let rows: Vec<Value> = serde_json::from_slice(&read_entry(&mut archive, name)?)
                    .with_context(|| format!("parsing {name}"))?;
                let base = name.rsplit('/').next().unwrap_or(name);
                let mut conn = self.lock();
                let tx = conn.transaction()?;
                if base.starts_with("term_bank_") {
                    terms += insert_terms(&tx, id, format, &rows, &mut compressor)?;
                } else if base.starts_with("term_meta_bank_") {
                    meta += insert_meta(&tx, id, &rows)?;
                } else if base.starts_with("kanji_bank_") {
                    kanji += insert_kanji(&tx, id, format, &rows)?;
                } else if base.starts_with("kanji_meta_bank_") {
                    meta += insert_kanji_meta(&tx, id, &rows)?;
                } else {
                    insert_tags(&tx, id, &rows)?;
                }
                tx.commit()?;
                drop(conn);
                progress((done + 1) as f32 / banks.len() as f32);
            }
            self.lock().execute(
                "UPDATE dictionaries SET terms = ?1, meta = ?2, kanji = ?3, complete = 1,
                     frequency = (SELECT COUNT(*) FROM term_meta WHERE dict = ?4 AND mode = 'freq')
                 WHERE id = ?4",
                params![terms, meta, kanji, id],
            )?;
            self.lock().execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
            Ok(())
        })();

        if let Err(err) = result {
            let _ = delete_rows(&self.lock(), id);
            return Err(err);
        }
        self.list()?
            .into_iter()
            .find(|d| d.id == id)
            .ok_or_else(|| anyhow!("import vanished"))
    }

    /// Look up the text starting at the hovered character.
    /// The words of a sentence, as the user's dictionaries see them: from
    /// each position the best entry (in the user's dictionary order), then
    /// on past what it matched; single kana (particles, endings) and what
    /// no dictionary knows are skipped. A greedy scan: it can split a word
    /// wrongly, so it's a hint (for the AI explanations), not an analysis.
    pub fn sentence_words(&self, text: &str, max: usize) -> Result<Vec<SentenceWord>> {
        let chars: Vec<char> = text.chars().collect();
        let mut words = Vec::new();
        let mut at = 0;
        while at < chars.len() && words.len() < max {
            let rest: String = chars[at..].iter().collect();
            let result = self.lookup(&rest)?;
            let Some(group) = result.groups.into_iter().find(|g| g.source_len > 0) else {
                at += 1;
                continue;
            };
            let len = group.source_len.min(chars.len() - at);
            let single_kana = len == 1 && matches!(chars[at], '\u{3040}'..='\u{30ff}');
            if !single_kana {
                let meanings: Vec<String> = group
                    .definitions
                    .iter()
                    .take(2)
                    .map(|d| {
                        let plain = glossary_plain(&d.glossary);
                        let short: String = plain.chars().take(160).collect();
                        if short.len() < plain.len() { format!("{short}…") } else { short }
                    })
                    .filter(|m| !m.is_empty())
                    .collect();
                words.push(SentenceWord {
                    source: group.source,
                    expression: group.expression,
                    reading: group.reading,
                    reasons: group.reasons,
                    meanings,
                    dictionary: group.definitions.first().map(|d| d.dictionary.clone()).unwrap_or_default(),
                });
            }
            at += len.max(1);
        }
        Ok(words)
    }

    pub fn lookup(&self, text: &str) -> Result<LookupResult> {
        let chars: Vec<char> = text.chars().take(MAX_SCAN_CHARS).collect();
        if chars.is_empty() {
            return Ok(LookupResult::default());
        }
        let conn = self.lock();
        let dicts = enabled_dictionaries(&conn)?;
        if dicts.is_empty() {
            return Ok(LookupResult::default());
        }

        let mut term_stmt = conn.prepare_cached(
            "SELECT dict, expression, reading, def_tags, rules, score, glossary, term_tags
             FROM terms WHERE expression = ?1 OR reading = ?1",
        )?;

        struct Hit {
            dict: i64,
            expression: String,
            reading: String,
            def_tags: String,
            score: i64,
            glossary: Vec<u8>,
            source_len: usize,
            reasons: Vec<&'static str>,
            /// Matched on the written form rather than only on the reading.
            by_expression: bool,
        }
        let mut hits: Vec<Hit> = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for len in (1..=chars.len()).rev() {
            let prefix: String = chars[..len].iter().collect();
            let mut variants = vec![prefix.clone()];
            let hiragana = deinflect::katakana_to_hiragana(&prefix);
            if hiragana != prefix {
                variants.push(hiragana);
            }
            for variant in variants {
                for candidate in deinflect::deinflect(&variant) {
                    let rows = term_stmt.query_map([&candidate.term], |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                            row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                            row.get::<_, Option<i64>>(5)?.unwrap_or(0),
                            row.get::<_, Option<Vec<u8>>>(6)?.unwrap_or_default(),
                        ))
                    })?;
                    for row in rows {
                        let (dict, expression, reading, def_tags, rules, score, glossary) = row?;
                        if !dicts.contains_key(&dict) {
                            continue;
                        }
                        // Some dictionaries keep the word class in the definition
                        // tags instead of `rules` (e.g. "vs" for 勉強).
                        let classes = rules_from_tags(&rules) | rules_from_tags(&def_tags);
                        if candidate.rules != 0 && classes & candidate.rules == 0 {
                            continue;
                        }
                        // The same entry reached by several paths: keep the longest.
                        let key = (dict, expression.clone(), reading.clone(), glossary.len(), score);
                        if !seen.insert(key) {
                            continue;
                        }
                        let by_expression = expression == candidate.term;
                        hits.push(Hit {
                            by_expression,
                            dict,
                            expression,
                            reading,
                            def_tags,
                            score,
                            glossary,
                            source_len: len,
                            reasons: candidate.reasons.clone(),
                        });
                    }
                }
            }
            // Like Yomitan: once something matched, shorter prefixes only add noise
            // for the first few results, but keep them so 食べ物 → 食べ also shows.
            if hits.len() >= MAX_GROUPS * 3 {
                break;
            }
        }

        // Group by word.
        let mut order: Vec<(String, String)> = Vec::new();
        let mut groups: HashMap<(String, String), TermGroup> = HashMap::new();
        hits.sort_by(|a, b| {
            b.source_len
                .cmp(&a.source_len)
                .then(b.by_expression.cmp(&a.by_expression))
                .then(dicts[&a.dict].1.cmp(&dicts[&b.dict].1))
                .then(b.score.cmp(&a.score))
        });
        for hit in hits {
            let key = (hit.expression.clone(), hit.reading.clone());
            let (dict_title, _) = &dicts[&hit.dict];
            let definition = Definition {
                dictionary: dict_title.clone(),
                dictionary_id: hit.dict,
                tags: resolve_tags(&conn, hit.dict, &hit.def_tags)?,
                glossary: self.decode_glossary(&conn, hit.dict, &hit.glossary),
            };
            let entry = groups.entry(key.clone()).or_insert_with(|| {
                order.push(key.clone());
                TermGroup {
                    expression: hit.expression.clone(),
                    reading: hit.reading.clone(),
                    source: chars[..hit.source_len].iter().collect(),
                    source_len: hit.source_len,
                    reasons: hit.reasons.iter().map(|r| r.to_string()).collect(),
                    by_expression: hit.by_expression,
                    definitions: Vec::new(),
                    frequencies: Vec::new(),
                    pitches: Vec::new(),
                }
            });
            entry.definitions.push(definition);
        }

        let mut result: Vec<TermGroup> = order.into_iter().filter_map(|k| groups.remove(&k)).collect();
        for group in &mut result {
            // The user's dictionary order wins over which entry matched longer.
            // Stable, so entries keep their score order within a dictionary.
            group.definitions.sort_by_key(|d| dicts.get(&d.dictionary_id).map_or(i64::MAX, |(_, p)| *p));
            attach_meta(&conn, &dicts, group)?;
        }
        // Longest match first, then most frequent (lowest rank) first.
        result.sort_by(|a, b| {
            b.source_len.cmp(&a.source_len).then(b.by_expression.cmp(&a.by_expression)).then_with(|| {
                let rank = |g: &TermGroup| {
                    g.frequencies.iter().filter_map(|f| f.value).fold(f64::INFINITY, f64::min)
                };
                rank(a).total_cmp(&rank(b))
            })
        });
        result.truncate(MAX_GROUPS);

        // Kanji details for every kanji in the best match (食べ物 → 食, 物),
        // or the hovered character when nothing matched.
        let source: String = match result.first() {
            Some(group) => group.expression.clone(),
            None => chars[..1].iter().collect(),
        };
        let kanji = kanji_for_text(&conn, &dicts, &source)?;
        Ok(LookupResult { groups: result, kanji })
    }

    /// Reading of an exact written form, from the highest-priority enabled
    /// dictionary that has it (its best-ranked entry). For furigana on words
    /// the furigana dictionary doesn't know.
    pub fn reading_of(&self, expression: &str) -> Result<Option<String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT t.reading FROM terms t JOIN dictionaries d ON d.id = t.dict
             WHERE t.expression = ?1 AND d.enabled = 1 AND d.complete = 1
               AND t.reading <> '' AND t.reading <> t.expression
             ORDER BY d.priority, t.score DESC LIMIT 1",
        )?;
        let mut rows = stmt.query([expression])?;
        Ok(match rows.next()? {
            Some(row) => Some(row.get(0)?),
            None => None,
        })
    }

    /// Every reading the enabled dictionaries give an exact written form:
    /// word dictionaries first (by priority, best-ranked entry first), then
    /// JmdictFurigana. Empty when none knows it.
    pub fn readings(&self, expression: &str) -> Result<Vec<String>> {
        let conn = self.lock();
        let mut out: Vec<String> = Vec::new();
        let mut terms = conn.prepare_cached(
            "SELECT t.reading FROM terms t JOIN dictionaries d ON d.id = t.dict
             WHERE t.expression = ?1 AND d.enabled = 1 AND d.complete = 1
               AND t.reading <> '' AND t.reading <> t.expression
             ORDER BY d.priority, t.score DESC",
        )?;
        let mut furigana = conn.prepare_cached(
            "SELECT f.reading FROM furigana f JOIN dictionaries d ON d.id = f.dict
             WHERE f.text = ?1 AND d.enabled = 1 AND d.complete = 1 ORDER BY f.rowid",
        )?;
        for stmt in [&mut terms, &mut furigana] {
            for reading in stmt.query_map([expression], |row| row.get::<_, String>(0))? {
                let reading = reading?;
                if !out.contains(&reading) {
                    out.push(reading);
                }
            }
        }
        Ok(out)
    }

    /// How `reading` spreads over the kanji of `text`, from JmdictFurigana:
    /// (written part, its reading — None for kana written as is).
    pub fn furigana_split(&self, text: &str, reading: &str) -> Result<Option<Vec<(String, Option<String>)>>> {
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT f.parts FROM furigana f JOIN dictionaries d ON d.id = f.dict
             WHERE f.text = ?1 AND f.reading = ?2 AND d.enabled = 1 AND d.complete = 1 LIMIT 1",
        )?;
        let mut rows = stmt.query(params![text, reading])?;
        let Some(row) = rows.next()? else { return Ok(None) };
        let parts: String = row.get(0)?;
        Ok(serde_json::from_str(&parts).ok())
    }

    /// Import JmdictFurigana (`JmdictFurigana.json` in the zip): each word
    /// and reading with the reading split over its kanji.
    fn import_furigana(
        &self,
        archive: &mut zip::ZipArchive<std::fs::File>,
        name: &str,
        source_url: Option<&str>,
        mut progress: impl FnMut(f32),
    ) -> Result<DictionaryInfo> {
        #[derive(serde::Deserialize)]
        struct Piece {
            ruby: String,
            #[serde(default)]
            rt: Option<String>,
        }
        #[derive(serde::Deserialize)]
        struct Entry {
            text: String,
            reading: String,
            furigana: Vec<Piece>,
        }
        let title = name.rsplit('/').next().unwrap_or(name).trim_end_matches(".json").to_string();
        let bytes = read_entry(archive, name)?;
        let text = std::str::from_utf8(&bytes).context("not UTF-8")?.trim_start_matches('\u{feff}');
        let entries: Vec<Entry> = serde_json::from_str(text).with_context(|| format!("parsing {name}"))?;
        progress(0.2);

        let id = {
            let conn = self.lock();
            let exists: Option<i64> = conn
                .query_row("SELECT id FROM dictionaries WHERE title = ?1", [&title], |r| r.get(0))
                .optional()?;
            if exists.is_some() {
                bail!("“{title}” is already installed — remove it first to reinstall");
            }
            let priority: i64 =
                conn.query_row("SELECT COALESCE(MAX(priority), 0) + 1 FROM dictionaries", [], |r| r.get(0))?;
            conn.execute(
                "INSERT INTO dictionaries (title, revision, author, url, description, attribution,
                     priority, enabled, source_url, imported_at, complete)
                 VALUES (?1, NULL, ?2, ?3, ?4, ?5, ?6, 1, ?7, ?8, 0)",
                params![
                    title,
                    "Doublevil",
                    "https://github.com/Doublevil/JmdictFurigana",
                    "How each JMdict word's reading spreads over its kanji, for better furigana.",
                    "JmdictFurigana (MIT), from JMdict (EDRDG, CC BY-SA 4.0)",
                    priority,
                    source_url,
                    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64,
                ],
            )?;
            conn.last_insert_rowid()
        };

        let result = (|| -> Result<()> {
            let total = entries.len().max(1);
            for (chunk_index, chunk) in entries.chunks(20_000).enumerate() {
                let mut conn = self.lock();
                let tx = conn.transaction()?;
                {
                    let mut insert =
                        tx.prepare_cached("INSERT INTO furigana (dict, text, reading, parts) VALUES (?1, ?2, ?3, ?4)")?;
                    for entry in chunk {
                        let parts: Vec<(&str, Option<&str>)> =
                            entry.furigana.iter().map(|p| (p.ruby.as_str(), p.rt.as_deref())).collect();
                        insert.execute(params![id, entry.text, entry.reading, serde_json::to_string(&parts)?])?;
                    }
                }
                tx.commit()?;
                drop(conn);
                progress(0.2 + 0.8 * ((chunk_index + 1) * 20_000).min(total) as f32 / total as f32);
            }
            self.lock().execute(
                "UPDATE dictionaries SET furigana = ?1, complete = 1 WHERE id = ?2",
                params![entries.len() as i64, id],
            )?;
            self.lock().execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
            Ok(())
        })();
        if let Err(err) = result {
            let _ = delete_rows(&self.lock(), id);
            return Err(err);
        }
        self.list()?
            .into_iter()
            .find(|d| d.id == id)
            .ok_or_else(|| anyhow!("import vanished"))
    }

    /// Kanji details for every distinct kanji in `text`, from enabled dictionaries.
    pub fn kanji(&self, text: &str) -> Result<Vec<KanjiEntry>> {
        let conn = self.lock();
        let dicts = enabled_dictionaries(&conn)?;
        kanji_for_text(&conn, &dicts, text)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn decode_glossary(&self, conn: &Connection, dict: i64, blob: &[u8]) -> Value {
        let decoded = match self.decoder_dict(conn, dict) {
            Ok(Some(zdict)) => zstd::bulk::Decompressor::with_dictionary(&zdict)
                .and_then(|mut d| d.decompress(blob, 16 * 1024 * 1024)),
            Ok(None) => zstd::bulk::decompress(blob, 16 * 1024 * 1024),
            Err(_) => return Value::Null,
        };
        decoded
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null)
    }
}

fn is_kanji(c: char) -> bool {
    matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF)
}

fn delete_rows(conn: &Connection, id: i64) -> Result<()> {
    for table in ["terms", "term_meta", "kanji", "kanji_meta", "tags", "furigana"] {
        conn.execute(&format!("DELETE FROM {table} WHERE dict = ?1"), [id])?;
    }
    conn.execute("DELETE FROM dictionaries WHERE id = ?1", [id])?;
    Ok(())
}

/// id → (title, priority) for enabled, fully imported dictionaries.
fn enabled_dictionaries(conn: &Connection) -> Result<HashMap<i64, (String, i64)>> {
    let mut stmt =
        conn.prepare_cached("SELECT id, title, priority FROM dictionaries WHERE enabled = 1 AND complete = 1")?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn read_entry(archive: &mut zip::ZipArchive<std::fs::File>, name: &str) -> Result<Vec<u8>> {
    // Usually at the root, but some zips nest everything in a folder.
    let full_name = (0..archive.len())
        .filter_map(|i| archive.by_index(i).ok().and_then(|f| f.name().ok().map(|n| n.to_string())))
        .find(|n| n == name || n.rsplit('/').next() == Some(name))
        .ok_or_else(|| anyhow!("{name} missing — is this a Yomitan dictionary?"))?;
    let mut file = archive.by_name(&full_name)?;
    let mut bytes = Vec::with_capacity(file.size() as usize);
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn as_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Train a zstd dictionary on a sample of glossaries: Yomitan's structured
/// content repeats the same keys and tags in every entry, so a shared
/// dictionary compresses ~8x versus ~2.5x per entry.
fn train_glossary_dictionary(
    archive: &mut zip::ZipArchive<std::fs::File>,
    banks: &[String],
    format: i64,
) -> Option<Vec<u8>> {
    let first = banks.iter().find(|b| b.rsplit('/').next().is_some_and(|n| n.starts_with("term_bank_")))?;
    let rows: Vec<Value> = serde_json::from_slice(&read_entry(archive, first).ok()?).ok()?;
    let samples: Vec<Vec<u8>> = rows
        .iter()
        .filter_map(|row| row.as_array().map(|items| glossary_of(items, format).to_string().into_bytes()))
        .take(4000)
        .collect();
    if samples.len() < 100 {
        return None;
    }
    zstd::dict::from_samples(&samples, 64 * 1024).ok()
}

fn glossary_of(items: &[Value], format: i64) -> Value {
    if format == 1 || !items.get(5).is_some_and(Value::is_array) {
        Value::Array(items.get(5..).map(<[Value]>::to_vec).unwrap_or_default())
    } else {
        items[5].clone()
    }
}

fn insert_terms(
    tx: &rusqlite::Transaction,
    dict: i64,
    format: i64,
    rows: &[Value],
    compressor: &mut zstd::bulk::Compressor,
) -> Result<i64> {
    let mut stmt = tx.prepare_cached(
        "INSERT INTO terms (dict, expression, reading, def_tags, rules, score, glossary, sequence, term_tags)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;
    let mut count = 0;
    for row in rows {
        let Some(items) = row.as_array() else { continue };
        if items.len() < 5 {
            continue;
        }
        let expression = as_text(&items[0]);
        let mut reading = as_text(&items[1]);
        if reading.is_empty() {
            reading = expression.clone();
        }
        // v1: glossary entries are the trailing strings; v3: an array at [5].
        let glossary = glossary_of(items, format);
        let (sequence, term_tags) = if format == 1 || !items.get(5).is_some_and(Value::is_array) {
            (None, String::new())
        } else {
            (items.get(6).and_then(Value::as_i64), items.get(7).map(as_text).unwrap_or_default())
        };
        let glossary = compressor.compress(glossary.to_string().as_bytes())?;
        stmt.execute(params![
            dict,
            expression,
            reading,
            as_text(&items[2]),
            as_text(&items[3]),
            items[4].as_i64().unwrap_or(0),
            glossary,
            sequence,
            term_tags,
        ])?;
        count += 1;
    }
    Ok(count)
}

fn insert_meta(tx: &rusqlite::Transaction, dict: i64, rows: &[Value]) -> Result<i64> {
    let mut stmt =
        tx.prepare_cached("INSERT INTO term_meta (dict, expression, mode, data) VALUES (?1, ?2, ?3, ?4)")?;
    let mut count = 0;
    for row in rows {
        let Some([expression, mode, data, ..]) = row.as_array().map(Vec::as_slice) else { continue };
        stmt.execute(params![dict, as_text(expression), as_text(mode), data.to_string()])?;
        count += 1;
    }
    Ok(count)
}

fn insert_kanji(tx: &rusqlite::Transaction, dict: i64, format: i64, rows: &[Value]) -> Result<i64> {
    let mut stmt = tx.prepare_cached(
        "INSERT INTO kanji (dict, character, onyomi, kunyomi, tags, meanings) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    let mut count = 0;
    for row in rows {
        let Some(items) = row.as_array() else { continue };
        if items.len() < 4 {
            continue;
        }
        let meanings = if format == 1 || !items.get(4).is_some_and(Value::is_array) {
            Value::Array(items[4..].to_vec())
        } else {
            items[4].clone()
        };
        stmt.execute(params![
            dict,
            as_text(&items[0]),
            as_text(&items[1]),
            as_text(&items[2]),
            as_text(&items[3]),
            meanings.to_string(),
        ])?;
        count += 1;
    }
    Ok(count)
}

fn insert_kanji_meta(tx: &rusqlite::Transaction, dict: i64, rows: &[Value]) -> Result<i64> {
    let mut stmt =
        tx.prepare_cached("INSERT INTO kanji_meta (dict, character, mode, data) VALUES (?1, ?2, ?3, ?4)")?;
    let mut count = 0;
    for row in rows {
        let Some([character, mode, data, ..]) = row.as_array().map(Vec::as_slice) else { continue };
        stmt.execute(params![dict, as_text(character), as_text(mode), data.to_string()])?;
        count += 1;
    }
    Ok(count)
}

fn insert_tags(tx: &rusqlite::Transaction, dict: i64, rows: &[Value]) -> Result<()> {
    let mut stmt =
        tx.prepare_cached("INSERT INTO tags (dict, name, category, notes) VALUES (?1, ?2, ?3, ?4)")?;
    for row in rows {
        let Some(items) = row.as_array() else { continue };
        if items.is_empty() {
            continue;
        }
        stmt.execute(params![
            dict,
            as_text(&items[0]),
            items.get(1).map(as_text).unwrap_or_default(),
            items.get(3).map(as_text).unwrap_or_default(),
        ])?;
    }
    Ok(())
}

fn resolve_tags(conn: &Connection, dict: i64, names: &str) -> Result<Vec<Tag>> {
    let mut stmt = conn.prepare_cached("SELECT category, notes FROM tags WHERE dict = ?1 AND name = ?2")?;
    let mut tags = Vec::new();
    for name in names.split_whitespace() {
        let found: Option<(Option<String>, Option<String>)> =
            stmt.query_row(params![dict, name], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let (category, notes) = found.unwrap_or_default();
        tags.push(Tag {
            name: name.to_string(),
            category: category.unwrap_or_default(),
            notes: notes.unwrap_or_default(),
        });
    }
    Ok(tags)
}

/// Frequency values come as a number, a string, `{value, displayValue}`, or
/// any of those wrapped in `{reading, frequency}`.
fn parse_frequency(data: &Value, reading: &str) -> Option<(String, Option<f64>)> {
    let inner = match data {
        Value::Object(map) if map.contains_key("reading") => {
            if map["reading"].as_str() != Some(reading) {
                return None;
            }
            map.get("frequency")?
        }
        other => other,
    };
    match inner {
        Value::Number(n) => Some((n.to_string(), n.as_f64())),
        Value::String(s) => Some((s.clone(), s.split(|c: char| !c.is_ascii_digit()).find(|p| !p.is_empty())?.parse().ok())),
        Value::Object(map) => {
            let value = map.get("value").and_then(Value::as_f64);
            let display = map
                .get("displayValue")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| value.map(|v| v.to_string()))?;
            Some((display, value))
        }
        _ => None,
    }
}

fn attach_meta(conn: &Connection, dicts: &HashMap<i64, (String, i64)>, group: &mut TermGroup) -> Result<()> {
    let mut stmt = conn.prepare_cached("SELECT dict, mode, data FROM term_meta WHERE expression = ?1")?;
    let rows = stmt.query_map([&group.expression], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
    })?;
    let mut found = Vec::new();
    for row in rows {
        let (dict, mode, data) = row?;
        let Some((title, priority)) = dicts.get(&dict) else { continue };
        let Ok(data) = serde_json::from_str::<Value>(&data) else { continue };
        found.push((*priority, title.clone(), mode, data));
    }
    found.sort_by_key(|f| f.0);
    for (_, title, mode, data) in found {
        match mode.as_str() {
            "freq" => {
                if let Some((display, value)) = parse_frequency(&data, &group.reading) {
                    group.frequencies.push(Frequency { dictionary: title, display, value });
                }
            }
            "pitch" => {
                if data["reading"].as_str() != Some(group.reading.as_str()) {
                    continue;
                }
                let positions: Vec<i64> = data["pitches"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|p| p["position"].as_i64())
                    .collect();
                if !positions.is_empty() {
                    group.pitches.push(Pitch { dictionary: title, reading: group.reading.clone(), positions });
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn kanji_for_text(conn: &Connection, dicts: &HashMap<i64, (String, i64)>, text: &str) -> Result<Vec<KanjiEntry>> {
    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::new();
    for c in text.chars().filter(|c| is_kanji(*c)) {
        if seen.insert(c) {
            entries.extend(kanji_entries(conn, dicts, &c.to_string())?);
        }
    }
    Ok(entries)
}

/// Plain text of a Yomitan glossary for flashcards: meanings only (no
/// furigana, examples, cross-references or attribution), one sense per line
/// joined with "; ".
pub fn glossary_plain(glossary: &Value) -> String {
    const SKIP: &[&str] = &[
        "example-sentence", "attribution", "xref", "forms", "references", "extra-info",
        "part-of-speech-info", "misc-info",
    ];
    const BLOCK: &[&str] = &["li", "div", "tr", "ol", "ul", "details"];
    fn walk(node: &Value, out: &mut String) {
        match node {
            Value::String(text) => out.push_str(text),
            Value::Array(items) => {
                // `[form, [rules]]` deinflection entries carry no meaning.
                if items.len() == 2 && items[0].is_string() && items[1].is_array() {
                    return;
                }
                for item in items {
                    walk(item, out);
                    out.push('\n');
                }
            }
            Value::Object(map) => {
                if map.get("type").and_then(Value::as_str) == Some("text") {
                    out.push_str(map.get("text").and_then(Value::as_str).unwrap_or(""));
                    return;
                }
                let tag = map.get("tag").and_then(Value::as_str).unwrap_or("");
                if matches!(tag, "rt" | "rp" | "img") || map.get("type").and_then(Value::as_str) == Some("image") {
                    return;
                }
                if let Some(role) = map.get("data").and_then(|d| d.get("content")).and_then(Value::as_str) {
                    if SKIP.contains(&role) {
                        return;
                    }
                }
                let block = BLOCK.contains(&tag);
                if block {
                    out.push('\n');
                }
                if let Some(content) = map.get("content") {
                    walk(content, out);
                }
                if block {
                    out.push('\n');
                }
            }
            _ => {}
        }
    }
    let mut out = String::new();
    walk(glossary, &mut out);
    out.lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("; ")
}

fn kanji_entries(
    conn: &Connection,
    dicts: &HashMap<i64, (String, i64)>,
    character: &str,
) -> Result<Vec<KanjiEntry>> {
    let mut stmt =
        conn.prepare_cached("SELECT dict, onyomi, kunyomi, meanings FROM kanji WHERE character = ?1")?;
    let rows = stmt.query_map([character], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            r.get::<_, Option<String>>(3)?.unwrap_or_default(),
        ))
    })?;
    let mut entries = Vec::new();
    for row in rows {
        let (dict, onyomi, kunyomi, meanings) = row?;
        let Some((title, _)) = dicts.get(&dict) else { continue };
        let meanings: Vec<String> = serde_json::from_str::<Vec<Value>>(&meanings)
            .unwrap_or_default()
            .iter()
            .map(as_text)
            .collect();
        entries.push(KanjiEntry {
            character: character.to_string(),
            dictionary: title.clone(),
            onyomi,
            kunyomi,
            meanings,
            frequencies: Vec::new(),
        });
    }
    if entries.is_empty() {
        return Ok(entries);
    }

    // Kanji frequency dictionaries (kanji_meta_bank), shown on the first entry.
    let mut stmt = conn.prepare_cached("SELECT dict, data FROM kanji_meta WHERE character = ?1 AND mode = 'freq'")?;
    let rows = stmt.query_map([character], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    let mut frequencies = Vec::new();
    for row in rows {
        let (dict, data) = row?;
        let Some((title, priority)) = dicts.get(&dict) else { continue };
        let Ok(data) = serde_json::from_str::<Value>(&data) else { continue };
        if let Some((display, value)) = parse_frequency(&data, "") {
            frequencies.push((*priority, Frequency { dictionary: title.clone(), display, value }));
        }
    }
    frequencies.sort_by_key(|f| f.0);
    entries[0].frequencies = frequencies.into_iter().map(|f| f.1).collect();
    Ok(entries)
}

/// Download `url` to `dest`, reporting 0.0..=1.0 (or -1 when the size is unknown).
pub async fn download(url: &str, dest: &Path, mut progress: impl FnMut(f32)) -> Result<()> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;

    let response = reqwest::Client::builder()
        .user_agent("Kotoba (dictionary download)")
        .build()?
        .get(url)
        .send()
        .await
        .with_context(|| format!("downloading {url}"))?
        .error_for_status()?;
    let total = response.content_length();
    let mut file = tokio::fs::File::create(dest).await?;
    let mut stream = response.bytes_stream();
    let mut done: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("download interrupted")?;
        file.write_all(&chunk).await?;
        done += chunk.len() as u64;
        progress(total.map_or(-1.0, |t| done as f32 / t.max(1) as f32));
    }
    file.flush().await?;
    Ok(())
}

/// Curated, verified downloads for the “Add dictionary” list. Entries of
/// the same `family` (one dictionary in several languages or editions) are
/// shown as one card that expands to its variants.
///
/// Only openly licensed sources with stable links (GitHub releases/repos,
/// the Wiktionary project's CDN). Commercial 国語辞典 are deliberately left
/// out: users who own them can use “Import .zip…”.
#[derive(Debug, Clone, Serialize)]
pub struct CatalogEntry {
    pub id: String,
    pub family: &'static str,
    /// Language or edition, e.g. "English", "Spanish", "Kana".
    pub variant: String,
    pub category: &'static str,
    pub description: &'static str,
    pub size_mb: f32,
    pub url: String,
    /// Suggested in Settings while missing: a good set to start with (word
    /// meanings, kanji, frequency, furigana). Nothing is installed without
    /// the user, and Kotoba works with whichever dictionaries they choose.
    pub recommended: bool,
}

pub fn catalog() -> &'static [CatalogEntry] {
    static CATALOG: std::sync::OnceLock<Vec<CatalogEntry>> = std::sync::OnceLock::new();
    CATALOG.get_or_init(build_catalog)
}

const JMDICT: &str = "https://github.com/yomidevs/jmdict-yomitan/releases/latest/download/";
const WIKTIONARY: &str = "https://pub-c3d38cca4dc2403b88934c56748f5144.r2.dev/releases/latest/";
const MARVNC: &str = "https://github.com/MarvNC/yomichan-dictionaries/raw/master/dl/";
const KUUUBE: &str = "https://github.com/Kuuuube/yomitan-dictionaries/raw/main/dictionaries/";

struct Family {
    family: &'static str,
    category: &'static str,
    description: &'static str,
}

fn build_catalog() -> Vec<CatalogEntry> {
    let mut list = Vec::new();
    let mut add = |f: &Family, id: &str, variant: &str, size_mb: f32, url: String, recommended: bool| {
        list.push(CatalogEntry {
            id: id.to_string(),
            family: f.family,
            variant: variant.to_string(),
            category: f.category,
            description: f.description,
            size_mb,
            url,
            recommended,
        });
    };

    // ------------------------------------------------------- definitions --
    // Jitendex is JMdict reformatted (structured layout, example sentences):
    // listed under its own name, since that's how people look for it.
    let jitendex = Family {
        family: "Jitendex",
        category: "Word meanings",
        description: "English meanings of words, with example sentences (built from JMdict).",
    };
    add(
        &jitendex,
        "jitendex",
        "English",
        38.9,
        "https://github.com/stephenmk/stephenmk.github.io/releases/latest/download/jitendex-yomitan.zip".into(),
        true,
    );
    let jmdict = Family {
        family: "JMdict",
        category: "Word meanings",
        description: "Meanings of words, in the language you pick.",
    };
    for (id, variant, file, size) in [
        ("jmdict-en", "English — plain", "JMdict_english.zip", 15.7),
        ("jmdict-en-examples", "English — plain, with examples", "JMdict_english_with_examples.zip", 18.2),
        ("jmdict-en-no-names", "English — plain, without names", "JMdict_english_without_proper_names.zip", 15.3),
        ("jmdict-es", "Spanish", "JMdict_spanish.zip", 1.3),
        ("jmdict-de", "German", "JMdict_german.zip", 6.4),
        ("jmdict-fr", "French", "JMdict_french.zip", 0.6),
        ("jmdict-ru", "Russian", "JMdict_russian.zip", 3.5),
        ("jmdict-nl", "Dutch", "JMdict_dutch.zip", 3.1),
        ("jmdict-hu", "Hungarian", "JMdict_hungarian.zip", 1.8),
        ("jmdict-sv", "Swedish", "JMdict_swedish.zip", 0.4),
        ("jmdict-sl", "Slovenian", "JMdict_slovenian.zip", 0.3),
    ] {
        add(&jmdict, id, variant, size, format!("{JMDICT}{file}"), false);
    }

    let wiktionary = Family {
        family: "Wiktionary",
        category: "Word meanings",
        description: "Extra meanings from Wiktionary, incl. slang and newer words.",
    };
    for (code, variant, size) in [
        ("en", "English", 22.1),
        ("zh", "Chinese", 7.0),
        ("fr", "French", 2.0),
        ("ko", "Korean", 0.8),
        ("th", "Thai", 0.8),
        ("ru", "Russian", 0.5),
        ("pt", "Portuguese", 0.4),
        ("pl", "Polish", 0.4),
        ("ku", "Kurdish", 0.3),
        ("tr", "Turkish", 0.2),
        ("it", "Italian", 0.1),
        ("nl", "Dutch", 0.1),
        ("el", "Greek", 0.1),
        ("es", "Spanish", 0.1),
        ("ms", "Malay", 0.1),
        ("de", "German", 0.03),
        ("id", "Indonesian", 0.02),
    ] {
        add(&wiktionary, &format!("wiktionary-ja-{code}"), variant, size, format!("{WIKTIONARY}kty-ja-{code}.zip"), false);
    }

    // ------------------------------------------------------- monolingual --
    let wiktionary_ja = Family {
        family: "Wiktionary 日本語版",
        category: "Word meanings in Japanese",
        description: "Meanings explained in Japanese.",
    };
    add(&wiktionary_ja, "wiktionary-ja-ja", "日本語", 13.1, format!("{WIKTIONARY}kty-ja-ja.zip"), false);

    let wikipedia = Family {
        family: "Wikipedia 日本語版",
        category: "Word meanings in Japanese",
        description: "Short encyclopedia summaries for names, places and titles.",
    };
    add(
        &wikipedia,
        "wikipedia-ja",
        "日本語",
        211.9,
        "https://github.com/MarvNC/wikipedia-yomitan/releases/latest/download/ja.Wikipedia.2022-12-01.v1.6.1.zip".into(),
        false,
    );

    // ------------------------------------------------------------- names --
    let jmnedict = Family {
        family: "JMnedict",
        category: "Names",
        description: "Recognizes names of people and places.",
    };
    add(&jmnedict, "jmnedict", "English", 11.4, format!("{JMDICT}JMnedict.zip"), false);

    // ------------------------------------------------------------- kanji --
    let kanjidic = Family {
        family: "KANJIDIC",
        category: "Kanji",
        description: "Readings and meaning of each kanji.",
    };
    for (id, variant, file, size, recommended) in [
        ("kanjidic-en", "English", "KANJIDIC_english.zip", 0.7, true),
        ("kanjidic-es", "Spanish", "KANJIDIC_spanish.zip", 0.3, false),
        ("kanjidic-fr", "French", "KANJIDIC_french.zip", 0.3, false),
        ("kanjidic-pt", "Portuguese", "KANJIDIC_portuguese.zip", 0.3, false),
    ] {
        add(&kanjidic, id, variant, size, format!("{JMDICT}{file}"), recommended);
    }
    let wiktionary_kanji = Family {
        family: "Wiktionary Kanji",
        category: "Kanji",
        description: "Kanji details explained in Japanese.",
    };
    add(&wiktionary_kanji, "wiktionary-kanji", "日本語", 0.7, format!("{MARVNC}%5BKanji%5D%20Wiktionary.zip"), false);
    let jpdb_kanji = Family {
        family: "JPDB Kanji",
        category: "Kanji",
        description: "Kanji keywords and components.",
    };
    add(&jpdb_kanji, "jpdb-kanji", "English", 0.4, format!("{MARVNC}%5BKanji%5D%20JPDB%20Kanji.zip"), false);
    let variants = Family {
        family: "Kanji variants",
        category: "Kanji",
        description: "Old and alternative forms of kanji.",
    };
    add(&variants, "kanji-variants-mozc", "mozc", 0.02, format!("{MARVNC}%5BKanji%5D%20mozc%20Kanji%20Variants.zip"), false);
    add(&variants, "kanji-variants-jitai", "jitai", 0.01, format!("{MARVNC}%5BKanji%5D%20jitai.zip"), false);

    // --------------------------------------------------------- frequency --
    let jpdb = Family {
        family: "JPDB v2.2 Frequency",
        category: "Frequency",
        description: "Shows how common a word is and puts common words first.",
    };
    for (id, variant, file, size, recommended) in [
        ("jpdb-freq", "Kana", "JPDB_v2.2_Frequency_Kana_2024-10-13.zip", 6.0, true),
        ("jpdb-freq-kana-display", "Kana, display only", "JPDB_v2.2_Frequency_Kana_Display_Only_2024-10-13.zip", 5.6, false),
        ("jpdb-freq-plain", "Exact word only", "JPDB_v2.2_Frequency_2024-10-13.zip", 5.2, false),
    ] {
        add(&jpdb, id, variant, size, format!("{KUUUBE}{file}"), recommended);
    }
    let bccwj = Family {
        family: "BCCWJ",
        category: "Frequency",
        description: "How common a word is in written Japanese.",
    };
    add(&bccwj, "bccwj-freq", "SUW + LUW", 18.7, format!("{KUUUBE}BCCWJ_SUW_LUW_combined.zip"), false);
    let aozora = Family {
        family: "Aozora Bunko",
        category: "Frequency",
        description: "How common kanji compounds are in literature.",
    };
    add(&aozora, "aozora-freq", "熟語", 0.9, format!("{MARVNC}%5BFreq%5D%20Aozora%20Bunko.zip"), false);
    let jlpt = Family {
        family: "JLPT levels",
        category: "Frequency",
        description: "Shows the JLPT level of a word (N5–N1).",
    };
    add(&jlpt, "jlpt", "N5–N1", 0.1, "https://github.com/stephenmk/yomichan-jlpt-vocab/releases/latest/download/jlpt.zip".into(), false);

    let kanji_freq = Family {
        family: "Kanji frequency",
        category: "Kanji frequency",
        description: "How common each kanji is.",
    };
    for (id, variant, file, size) in [
        ("kanji-freq-jpdb", "JPDB", "%5BKanji%20Frequency%5D%20JPDB%20Kanji.zip", 0.03),
        ("kanji-freq-wikipedia", "Wikipedia", "%5BKanji%20Frequency%5D%20Wikipedia.zip", 0.1),
        ("kanji-freq-aozora", "Aozora Bunko", "%5BKanji%20Frequency%5D%20Aozora%20Bunko.zip", 0.08),
        ("kanji-freq-innocent", "Innocent Corpus (novels)", "%5BKanji%20Frequency%5D%20Innocent%20Corpus%20Kanji.zip", 0.07),
    ] {
        add(&kanji_freq, id, variant, size, format!("{MARVNC}{file}"), false);
    }

    // ------------------------------------------------------------- pitch --
    let wadoku = Family {
        family: "Wadoku Pitch Accent",
        category: "Pitch accent",
        description: "Pitch accent of each word.",
    };
    add(
        &wadoku,
        "wadoku-pitch",
        "—",
        4.4,
        "https://github.com/classicsc/wadoku-pitch-dictionary-for-yomitan/releases/latest/download/wadoku-pitch.zip".into(),
        false,
    );

    // ---------------------------------------------------------- furigana --
    // Not a Yomitan dictionary: imported into its own table (import_furigana).
    let furigana = Family {
        family: "JmdictFurigana",
        category: "Furigana",
        description: "Which kanji each part of a word's reading belongs to, and every reading a word has: better furigana.",
    };
    add(
        &furigana,
        FURIGANA_ID,
        "—",
        5.3,
        "https://github.com/Doublevil/JmdictFurigana/releases/latest/download/JmdictFurigana.json.zip".into(),
        true,
    );

    list
}

/// The installed dictionaries as a source of readings for furigana.
impl crate::furigana::ReadingSource for DictionaryStore {
    fn readings(&self, word: &str) -> Vec<String> {
        self.readings(word)
            .unwrap_or_default()
            .into_iter()
            .map(|reading| crate::furigana::to_hiragana(&reading))
            .collect()
    }

    fn split(&self, word: &str, reading: &str) -> Option<Vec<crate::furigana::Part>> {
        let parts = self.furigana_split(word, reading).ok()??;
        Some(
            parts
                .into_iter()
                .map(|(text, reading)| crate::furigana::Part { text, reading: reading.filter(|r| !r.is_empty()) })
                .collect(),
        )
    }
}

/// Catalog id of JmdictFurigana.
pub const FURIGANA_ID: &str = "jmdict-furigana";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_glossary_keeps_meanings_only() {
        let glossary = serde_json::json!([
            {"type": "structured-content", "content": [
                {"tag": "span", "data": {"content": "part-of-speech-info"}, "content": "noun"},
                {"tag": "ul", "data": {"content": "glossary"}, "content": [
                    {"tag": "li", "content": "study"},
                    {"tag": "li", "content": "diligence"}
                ]},
                {"tag": "div", "data": {"content": "example-sentence"}, "content": "学校で勉強する。"}
            ]},
            "plain gloss"
        ]);
        assert_eq!(glossary_plain(&glossary), "study; diligence; plain gloss");
    }
}

#[cfg(test)]
mod sentence_scan {
    /// The words of a sentence with real dictionaries (a copy of an
    /// installed database, path in KOTOBA_DICT_DB). Run by hand.
    #[test]
    #[ignore]
    fn words_of_a_manga_line() {
        let Ok(path) = std::env::var("KOTOBA_DICT_DB") else { return };
        let store = super::DictionaryStore::open(std::path::Path::new(&path)).unwrap();
        for word in store.sentence_words("最後に一言を添えたいと思ったんだけどな", 30).unwrap() {
            println!("{} → {}（{}） {:?}: {:?} ({})", word.source, word.expression, word.reading, word.reasons, word.meanings, word.dictionary);
        }
    }
}
