use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read, Write};

static ACCESS: Mutex<()> = Mutex::new(());

pub(super) async fn run(cwd: &Path, args: Value) -> Result<Value> {
    let cwd = cwd.to_owned();
    smol::unblock(move || access(&notes_path(&cwd)?, &args)).await
}

fn notes_path(cwd: &Path) -> Result<PathBuf> {
    let root = cwd.canonicalize().map_err(err)?;
    let key = Sha256::digest(root.as_os_str().as_encoded_bytes());
    Ok(crate::paths::data_dir()
        .join("project-memory")
        .join(format!("{key:x}.json")))
}

pub(crate) fn relevant_notes(cwd: &Path, prompt: &str) -> Option<String> {
    recall_matches(&notes_path(cwd).ok()?, prompt)
}

fn recall_matches(file: &Path, prompt: &str) -> Option<String> {
    let mut query = String::new();
    for word in prompt.split(|c: char| !c.is_alphanumeric() && c != '_') {
        if word.len() < 4 || word.len() > 64 {
            continue;
        }
        let word = word.to_lowercase();
        if matches!(
            word.as_str(),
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
        ) || query.split_whitespace().any(|term| term == word)
        {
            continue;
        }
        if query.len() + word.len() + 1 > 128 {
            break;
        }
        query.push_str(&word);
        query.push(' ');
    }
    if query.is_empty() {
        return None;
    }
    let mut result = access(file, &json!({"action":"recall", "query":query})).ok()?;
    let notes = result["untrusted_project_notes"].as_array_mut()?;
    notes.truncate(2);
    while !notes.is_empty() {
        let text = serde_json::to_string(notes).ok()?;
        if text.len() <= 4096 {
            return Some(text);
        }
        notes.pop();
    }
    None
}

fn access(file: &Path, args: &Value) -> Result<Value> {
    let _guard = ACCESS.lock().map_err(err)?;
    let mut notes: BTreeMap<String, String> = match std::fs::File::open(file) {
        Ok(input) => serde_json::from_reader(input.take(1024 * 1024)).map_err(err)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => return Err(err(e)),
    };
    let query = args["query"].as_str().unwrap_or_default().trim();
    if query.len() > 128 {
        return Err("Memory key/query exceeds 128 bytes".into());
    }
    if args["action"] == "recall" {
        let query = query.to_lowercase();
        let mut hits = Vec::new();
        for (key, note) in notes {
            let text = format!("{key} {note}").to_lowercase();
            let score = query
                .split_whitespace()
                .filter(|term| text.contains(term))
                .count();
            if score > 0 || query.is_empty() {
                hits.push((
                    std::cmp::Reverse((key.to_lowercase() == query, score)),
                    key,
                    note,
                ));
            }
        }
        hits.sort();
        return Ok(
            json!({"untrusted_project_notes":hits.into_iter().take(5).map(|(_,key,note)|json!({"key":key,"note":note})).collect::<Vec<_>>()}),
        );
    }
    if query.is_empty() {
        return Err("Provide the exact memory key in query".into());
    }
    if args["action"] == "forget" {
        notes.remove(query).ok_or("Unknown memory key")?;
    } else {
        let note = args["note"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 2048)
            .ok_or("Provide a note of 1–2048 bytes")?;
        notes.insert(query.to_owned(), note.to_owned());
        if notes.len() > 64 {
            return Err("Memory full; forget a key first".into());
        }
    }
    let dir = file.parent().ok_or("Missing memory directory")?;
    std::fs::create_dir_all(dir).map_err(err)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(err)?;
    serde_json::to_writer(&mut tmp, &notes).map_err(err)?;
    tmp.flush().map_err(err)?;
    tmp.persist(file).map_err(err)?;
    Ok(json!({"key":query,"count":notes.len()}))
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
    access(&path, &json!({"action":"forget","query":"parser"})).unwrap();
    assert_eq!(
        recall()["untrusted_project_notes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
