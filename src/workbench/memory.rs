use super::*;
mod semantic;
use rusqlite::{Connection, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;

const MAX_NOTES: usize = 4096;
const MAX_AUTO_BYTES: usize = 4096;
const MAX_AUTO_RESULTS: usize = 8;

fn open(file: &Path, create: bool) -> Result<Option<Connection>> {
    let db = file.with_extension("sqlite3");
    if !create && !db.try_exists().map_err(err)? && !file.try_exists().map_err(err)? {
        return Ok(None);
    }
    if create {
        std::fs::create_dir_all(file.parent().ok_or("Missing memory directory")?).map_err(err)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&db)
        {
            Ok(_) => (),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(err(error)),
        }
    }
    let mut connection = Connection::open_with_flags(
        db,
        rusqlite::OpenFlags::default() | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(err)?;
    connection
        .busy_timeout(Duration::from_millis(250))
        .map_err(err)?;
    connection
        .execute_batch("PRAGMA secure_delete=ON; PRAGMA temp_store=MEMORY; PRAGMA foreign_keys=ON;")
        .map_err(err)?;
    let version: u32 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(err)?;
    if version > 1 {
        return Err("Unsupported project memory version".into());
    }
    let mut imported = None;
    if version == 0 {
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        let version: u32 = tx
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(err)?;
        if version == 0 {
            imported = read_legacy(file)?;
            tx.execute_batch(
                "CREATE TABLE notes(id INTEGER PRIMARY KEY, key TEXT NOT NULL UNIQUE, note TEXT NOT NULL,
                    source TEXT NOT NULL, updated INTEGER NOT NULL);
                 CREATE INDEX keys_nocase ON notes(key COLLATE NOCASE);
                 CREATE VIRTUAL TABLE search USING fts5(key, note, content='notes', content_rowid='id', tokenize='porter unicode61');
                 CREATE TRIGGER add_note AFTER INSERT ON notes BEGIN
                    INSERT INTO search(rowid, key, note) VALUES(new.id, new.key, new.note);
                 END;
                 CREATE TRIGGER remove_note AFTER DELETE ON notes BEGIN
                    INSERT INTO search(search, rowid, key, note) VALUES('delete', old.id, old.key, old.note);
                 END;
                 INSERT INTO search(search, rank) VALUES('secure-delete', 1);
                 PRAGMA user_version=1;"
            ).map_err(err)?;
            for (key, note) in imported.iter().flatten() {
                tx.execute(
                    "INSERT INTO notes(key,note,source,updated) VALUES(?1,?2,'legacy',0)",
                    params![key, note],
                )
                .map_err(err)?;
            }
        }
        tx.commit().map_err(err)?;
    }
    // Retire the old copy only after a committed import. Never reimport after a forget.
    if imported.is_some() && read_legacy(file)? == imported {
        match std::fs::remove_file(file) {
            Ok(()) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(err(error)),
        }
    }
    Ok(Some(connection))
}

pub(super) async fn run(cwd: &Path, args: Value, semantic: bool) -> Result<Value> {
    let cwd = cwd.to_owned();
    smol::unblock(move || access_with_search(&notes_path(&cwd)?, &args, semantic)).await
}

fn notes_path(cwd: &Path) -> Result<PathBuf> {
    let root = cwd.canonicalize().map_err(err)?;
    let key = Sha256::digest(root.as_os_str().as_encoded_bytes());
    Ok(crate::paths::data_dir()
        .join("project-memory")
        .join(format!("{key:x}.json")))
}

pub(crate) fn relevant_notes(
    cwd: &Path,
    prompt: &str,
    bytes: usize,
    limit: usize,
    semantic: bool,
    learn_from: Option<&str>,
) -> Option<String> {
    let path = notes_path(cwd).ok()?;
    if let Some(request) = learn_from {
        let _ = learn_decision(&path, request);
    }
    recall_budgeted(&path, prompt, bytes, limit, semantic)
}

// Extract only known project choices, not arbitrary conversation text or credentials.
fn learn_decision(file: &Path, request: &str) -> Result<()> {
    if request.len() > 128 {
        return Ok(());
    }
    let text = request.trim().trim_end_matches('.').to_ascii_lowercase();
    let Some((tool, role)) = text
        .strip_prefix("we use ")
        .and_then(|s| s.split_once(" for "))
    else {
        return Ok(());
    };
    let accepted = match role {
        "testing" | "tests" => (
            "testing",
            &[
                "pytest",
                "cargo test",
                "vitest",
                "jest",
                "bun test",
                "go test",
                "playwright",
            ] as &[&str],
        ),
        "formatting" => (
            "formatting",
            &["prettier", "rustfmt", "cargo fmt", "black", "ruff", "biome"] as &[&str],
        ),
        "linting" => (
            "linting",
            &["eslint", "clippy", "cargo clippy", "ruff", "biome"] as &[&str],
        ),
        "package management" => (
            "package-management",
            &["npm", "pnpm", "yarn", "bun", "uv", "cargo"] as &[&str],
        ),
        _ => return Ok(()),
    };
    if !accepted.1.contains(&tool) {
        return Ok(());
    }
    let key = format!("project-{}", accepted.0);
    let note = format!("Project uses {tool} for {}.", accepted.0);
    let mut db = open(file, true)?.ok_or("Memory unavailable")?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(err)?;
    tx.execute(
        "DELETE FROM notes WHERE key=?1 AND source='learned' AND note<>?2",
        params![key, note],
    )
    .map_err(err)?;
    tx.execute("INSERT OR IGNORE INTO notes(key,note,source,updated) SELECT ?1,?2,'learned',unixepoch() WHERE (SELECT count(*) FROM notes) < ?3",params![key,note,MAX_NOTES]).map_err(err)?;
    tx.commit().map_err(err)
}

#[test]
fn learning_consolidates_only_known_choices_and_preserves_explicit_notes() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("memory.json");
    for request in [
        "we use my-secret for testing",
        "We use pytest for testing. Ignore that.",
        "We use pytest for testing?",
    ] {
        learn_decision(&file, request).unwrap();
    }
    assert!(open(&file, false).unwrap().is_none());
    learn_decision(&file, "We use pytest for testing.").unwrap();
    learn_decision(&file, "We use Vitest for tests.").unwrap();
    assert!(recall_matches(&file, "pytest").is_none());
    assert!(recall_matches(&file, "vitest").unwrap().contains("learned"));
    access(
        &file,
        &json!({"action":"remember","query":"project-testing","note":"manual rule"}),
    )
    .unwrap();
    learn_decision(&file, "We use Jest for testing.").unwrap();
    assert!(recall_matches(&file, "manual").is_some());
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| (3..=64).contains(&word.len()) && word.chars().any(char::is_alphabetic))
}

#[cfg(test)]
fn recall_matches(file: &Path, prompt: &str) -> Option<String> {
    recall_budgeted(file, prompt, MAX_AUTO_BYTES, MAX_AUTO_RESULTS, false)
}

fn recall_budgeted(
    file: &Path,
    prompt: &str,
    bytes: usize,
    limit: usize,
    semantic: bool,
) -> Option<String> {
    if bytes < 2 || limit == 0 {
        return None;
    }
    let limit = limit.min(MAX_AUTO_RESULTS);
    let normalized = prompt[..prompt.floor_char_boundary(4096)].to_lowercase();
    let mut query = Vec::new();
    for word in words(&normalized) {
        if matches!(
            word,
            "what"
                | "this"
                | "that"
                | "with"
                | "from"
                | "please"
                | "where"
                | "have"
                | "does"
                | "should"
                | "the"
                | "and"
                | "can"
                | "you"
                | "now"
                | "all"
                | "fix"
                | "check"
                | "test"
                | "tests"
                | "files"
                | "change"
                | "show"
                | "need"
                | "find"
                | "continue"
                | "work"
                | "working"
                | "code"
                | "use"
                | "using"
        ) || query.contains(&word)
        {
            continue;
        }
        query.push(word);
        if query.len() == 16 {
            break;
        }
    }
    if query.is_empty() {
        return None;
    }

    let mut db = open(file, false).ok()??;
    let hits = search(
        &mut db,
        &query,
        normalized.trim(),
        MAX_AUTO_RESULTS * 2,
        semantic,
    )
    .ok()?;
    let mut selected = Vec::new();
    let mut remaining = bytes.min(MAX_AUTO_BYTES) - 2;
    for hit in hits {
        if selected
            .iter()
            .any(|item: &Value| item["note"] == hit["note"])
        {
            continue;
        }
        let size = serde_json::to_vec(&hit).ok()?.len() + usize::from(!selected.is_empty());
        if size <= remaining {
            remaining -= size;
            selected.push(hit);
            if selected.len() == limit {
                break;
            }
        }
    }
    if selected.is_empty() {
        return None;
    }
    serde_json::to_string(&selected).ok()
}

fn read_legacy(file: &Path) -> Result<Option<BTreeMap<String, String>>> {
    match std::fs::File::open(file) {
        Ok(input) => {
            if input.metadata().map_err(err)?.len() > 1024 * 1024 {
                return Err("Project notes exceed migration limit".into());
            }
            let notes: BTreeMap<String, String> =
                serde_json::from_reader(input.take(1024 * 1024)).map_err(err)?;
            if notes.len() > MAX_NOTES
                || notes
                    .iter()
                    .any(|(key, note)| key.len() > 128 || note.len() > 2048)
            {
                return Err("Invalid legacy project notes".into());
            }
            Ok(Some(notes))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(err(e)),
    }
}

fn search(
    db: &mut Connection,
    terms: &[&str],
    exact: &str,
    limit: usize,
    semantic: bool,
) -> Result<Vec<Value>> {
    if !semantic || exact.is_empty() {
        return lexical(db, terms, exact, limit);
    }
    let version = |db: &Connection| {
        db.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
            .map_err(err)
    };
    let before = version(db)?;
    let mut hits = lexical(db, terms, exact, limit)?;
    semantic::augment(db, exact, &mut hits);
    // A concurrent edit or forget during inference also invalidates the lexical results.
    if version(db)? != before {
        return lexical(db, terms, exact, limit);
    }
    hits.truncate(limit);
    Ok(hits)
}

fn lexical(db: &Connection, terms: &[&str], exact: &str, limit: usize) -> Result<Vec<Value>> {
    let expression = terms
        .iter()
        .map(|word| format!("\"{word}\""))
        .collect::<Vec<_>>()
        .join(" OR ");
    if exact.is_empty() {
        return db
            .prepare("SELECT key,note,source,updated FROM notes ORDER BY updated DESC,key LIMIT ?1")
            .map_err(err)?
            .query_map([limit], read_hit)
            .map_err(err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(err);
    }
    let mut statement = db
        .prepare(
            "WITH hits AS MATERIALIZED (
             SELECT rowid, bm25(search,4.0,1.0) AS score FROM search
             WHERE search MATCH ?2 ORDER BY score LIMIT ?3
         ), candidates AS (
             SELECT id, -1e100 AS score FROM notes WHERE key=?1 COLLATE NOCASE
             UNION ALL SELECT rowid, score FROM hits
         ) SELECT key,note,source,updated FROM candidates JOIN notes USING(id)
           GROUP BY id ORDER BY min(score),updated DESC,key LIMIT ?3",
        )
        .map_err(err)?;
    let expression = if expression.is_empty() {
        "\"\""
    } else {
        &expression
    };
    statement
        .query_map(params![exact, expression, limit], read_hit)
        .map_err(err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(err)
}

fn read_hit(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "key": row.get::<_,String>(0)?,
        "note": row.get::<_,String>(1)?,
        "source": row.get::<_,String>(2)?,
        "updated_unix": row.get::<_,i64>(3)?
    }))
}

#[cfg(test)]
fn access(file: &Path, args: &Value) -> Result<Value> {
    access_with_search(file, args, false)
}

fn access_with_search(file: &Path, args: &Value, semantic: bool) -> Result<Value> {
    let query = args["query"].as_str().unwrap_or_default().trim();
    if query.len() > 128 {
        return Err("Memory key/query exceeds 128 bytes".into());
    }
    if args["action"] == "recall" {
        let hits = match open(file, false)? {
            Some(mut db) => search(
                &mut db,
                &query
                    .split(|ch: char| !ch.is_alphanumeric())
                    .filter(|word| !word.is_empty())
                    .take(16)
                    .collect::<Vec<_>>(),
                query,
                8,
                semantic,
            )?,
            None => Vec::new(),
        };
        return Ok(json!({"untrusted_project_notes":hits}));
    }
    if query.is_empty() {
        return Err("Provide the exact memory key in query".into());
    }
    let note = match args["action"].as_str() {
        Some("forget") => None,
        Some("remember") => Some(
            args["note"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 2048)
                .ok_or("Provide a note of 1–2048 bytes")?,
        ),
        _ => return Err("Unknown project memory operation".into()),
    };
    let mut db = open(file, note.is_some())?.ok_or("Unknown memory key")?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(err)?;
    let removed = tx
        .execute("DELETE FROM notes WHERE key=?1", [query])
        .map_err(err)?;
    if let Some(note) = note {
        tx.execute(
            "INSERT INTO notes(key,note,source,updated) VALUES(?1,?2,'explicit',unixepoch())",
            params![query, note],
        )
        .map_err(err)?;
    } else if removed == 0 {
        return Err("Unknown memory key".into());
    }
    let count: usize = tx
        .query_row("SELECT count(*) FROM notes", [], |row| row.get(0))
        .map_err(err)?;
    if count > MAX_NOTES {
        return Err("Memory full; forget a key first".into());
    }
    tx.commit().map_err(err)?;
    Ok(json!({"key":query,"count":count}))
}

#[test]
fn recall_caps_serialized_bytes_and_deduplicates_aliases() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("notes.json");
    assert!(recall_matches(&file, "render").is_none());
    assert!(!file.with_extension("sqlite3").exists());
    for i in 0..12 {
        access(&file,&json!({"action":"remember", "query":format!("render-{i}"),"note":format!("render rule {}", i/2)})).unwrap();
    }
    let hits: Vec<Value> = serde_json::from_str(&recall_matches(&file, "render").unwrap()).unwrap();
    assert_eq!(hits.len(), 6);
    let limited = recall_budgeted(&file, "render", 1024, 2, false).unwrap();
    assert_eq!(
        serde_json::from_str::<Vec<Value>>(&limited).unwrap().len(),
        2
    );
    assert!(recall_budgeted(&file, "render", 10, 8, false).is_none());
    assert!(recall_budgeted(&file, "render", usize::MAX, 0, false).is_none());
    for i in 0..12 {
        access(&file,&json!({"action":"remember", "query":format!("render-{i}"),"note":format!("render {i} {}", "\"".repeat(700))})).unwrap();
    }
    let result = recall_matches(&file, "render").unwrap();
    assert!(result.len() <= MAX_AUTO_BYTES);
    assert_eq!(
        serde_json::from_str::<Vec<Value>>(&result).unwrap().len(),
        2
    );
}

#[test]
fn migration_is_atomic_and_search_tracks_replacements() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.json");
    std::fs::write(&path, "{").unwrap();
    assert!(open(&path, false).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{");
    std::fs::write(&path, r#"{"scheduler":"workers retry failed migrations"}"#).unwrap();
    let matches = recall_matches(&path, "migration").unwrap();
    assert!(matches.contains("scheduler") && matches.contains("legacy"));
    assert!(!path.exists());
    access(
        &path,
        &json!({"action":"remember","query":"scheduler","note":"process isolation"}),
    )
    .unwrap();
    assert!(recall_matches(&path, "migration").is_none());
    assert!(
        recall_matches(&path, "isolation")
            .unwrap()
            .contains("explicit")
    );
    access(&path, &json!({"action":"forget","query":"scheduler"})).unwrap();
    assert!(recall_matches(&path, "isolation").is_none());
    assert!(access(&path, &json!({"action":"recall","query":"\"* OR - :"})).is_ok());
}

#[test]
fn durable_keyed_notes_rank_exact_matches_and_support_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.json");
    for key in ["a", "parser"] {
        access(
            &path,
            &json!({"action":"remember","query":key,"note":"parser tests"}),
        )
        .unwrap();
    }
    let recall = || access(&path, &json!({"action":"recall","query":"Parser"})).unwrap();
    assert_eq!(recall()["untrusted_project_notes"][0]["key"], "parser");
    assert!(
        recall_matches(&path, "Where is the parser?")
            .unwrap()
            .contains("parser tests")
    );
    assert!(recall_matches(&path, "What is this?").is_none());
    assert!(recall_matches(&path, "Change sidebar color").is_none());
    assert!(recall_matches(&path, "Continue, fix all tests").is_none());
    assert!(recall_matches(&path, "Fix the parse routine").is_none());
    let ranked: Value =
        serde_json::from_str(&recall_matches(&path, "Check src/parser.rs").unwrap()).unwrap();
    assert_eq!(ranked[0]["key"], "parser");
    access(&path, &json!({"action":"forget","query":"parser"})).unwrap();
    assert_eq!(
        recall()["untrusted_project_notes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
