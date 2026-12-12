use super::*;
use std::sync::OnceLock;

const DIM: usize = 384;
const BATCH: usize = 16;
const MODEL: &str = "all-minilm";
const MIN_SCORE: f32 = 0.30;

// Never discover endpoints from the environment or forward notes via proxies/redirects.
fn embed(input: &[String]) -> Option<Vec<Vec<i8>>> {
    static CLIENT: OnceLock<Option<reqwest::blocking::Client>> = OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            reqwest::blocking::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_millis(150))
                .timeout(Duration::from_millis(1200))
                .build()
                .ok()
        })
        .as_ref()?;
    // Don't send project data to a listener that doesn't advertise the local model.
    let tags = client
        .get("http://127.0.0.1:11434/api/tags")
        .timeout(Duration::from_millis(250))
        .send()
        .ok()?;
    if !tags.status().is_success() {
        return None;
    }
    let catalog: Value = serde_json::from_reader(tags.take(256 * 1024)).ok()?;
    if !catalog["models"].as_array()?.iter().any(|entry| {
        entry["name"]
            .as_str()
            .is_some_and(|name| name.strip_suffix(":latest").unwrap_or(name) == MODEL)
    }) {
        return None;
    }
    let response = client
        .post("http://127.0.0.1:11434/api/embed")
        .header("content-type", "application/json")
        .body(json!({"model":MODEL,"input":input}).to_string())
        .send()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mut bytes = Vec::new();
    response.take(256 * 1024).read_to_end(&mut bytes).ok()?;
    let data: Value = serde_json::from_slice(&bytes).ok()?;
    let rows = data["embeddings"].as_array()?;
    if rows.len() != input.len() {
        return None;
    }
    rows.iter()
        .map(|row| {
            let row = row.as_array()?;
            if row.len() != DIM {
                return None;
            }
            let values: Vec<f32> = row
                .iter()
                .map(|x| x.as_f64().map(|v| v as f32))
                .collect::<Option<_>>()?;
            let peak = values.iter().map(|v| v.abs()).fold(0.0, f32::max);
            if !peak.is_finite() || peak <= 0.0 {
                return None;
            }
            Some(
                values
                    .into_iter()
                    .map(|x| (x / peak * 127.0).round() as i8)
                    .collect(),
            )
        })
        .collect()
}

fn cosine(query: &[i8], vector: &[u8]) -> Option<f32> {
    if query.len() != DIM || vector.len() != DIM {
        return None;
    }
    let (mut dot, mut a, mut b) = (0i32, 0i32, 0i32);
    for (&x, &y) in query.iter().zip(vector) {
        let x = i32::from(x);
        let y = i32::from(y as i8);
        dot += x * y;
        a += x * x;
        b += y * y;
    }
    (a > 0 && b > 0).then(|| dot as f32 / (a as f32 * b as f32).sqrt())
}

pub(super) fn augment(db: &mut Connection, query: &str, hits: &mut Vec<Value>) -> Option<()> {
    augment_with(db, query, hits, embed)
}

fn augment_with(
    db: &mut Connection,
    query: &str,
    hits: &mut Vec<Value>,
    encode: impl FnOnce(&[String]) -> Option<Vec<Vec<i8>>>,
) -> Option<()> {
    if query.is_empty() {
        return None;
    }
    db.execute_batch("CREATE TABLE IF NOT EXISTS note_vectors(
        id INTEGER PRIMARY KEY REFERENCES notes(id) ON DELETE CASCADE, model TEXT NOT NULL, vector BLOB NOT NULL);").ok()?;
    let sql = "SELECT id,key,note FROM notes WHERE NOT EXISTS
        (SELECT 1 FROM note_vectors v WHERE v.id=notes.id AND v.model=?1)
        ORDER BY updated DESC,id DESC LIMIT ?2";
    let missing = db
        .prepare(sql)
        .ok()?
        .query_map(params![MODEL, BATCH], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .ok()?
        .collect::<rusqlite::Result<Vec<_>>>()
        .ok()?;
    let mut input = vec![query.to_owned()];
    input.extend(missing.iter().map(|(_, key, note)| format!("{key} {note}")));
    // Inference runs without a SQLite lock. A replaced note may reuse the same rowid.
    let vectors = encode(&input)?;
    let (q, notes) = vectors.split_first()?;
    if !missing.is_empty() {
        let tx = db.transaction().ok()?;
        for ((id, key, note), vector) in missing.iter().zip(notes) {
            tx.execute(
                "INSERT OR REPLACE INTO note_vectors(id,model,vector)
                SELECT id,?4,?5 FROM notes WHERE id=?1 AND key=?2 AND note=?3",
                params![
                    id,
                    key,
                    note,
                    MODEL,
                    vector.iter().map(|x| *x as u8).collect::<Vec<_>>()
                ],
            )
            .ok()?;
        }
        tx.commit().ok()?;
    }
    let tx = db.transaction().ok()?;
    let mut stmt = tx
        .prepare("SELECT id,vector FROM note_vectors WHERE model=?1 LIMIT ?2")
        .ok()?;
    let mut rows = stmt.query(params![MODEL, MAX_NOTES]).ok()?;
    let mut ranked = Vec::new();
    while let Some(row) = rows.next().ok()? {
        let v = row.get_ref(1).ok()?.as_blob().ok()?;
        if let Some(score) = cosine(q, v).filter(|score| *score >= MIN_SCORE) {
            ranked.push((score, row.get::<_, i64>(0).ok()?));
        }
    }
    ranked.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut semantic_hits = Vec::new();
    for (_, id) in ranked.into_iter().take(MAX_AUTO_RESULTS) {
        let item = tx
            .query_row(
                "SELECT key,note,source,updated FROM notes WHERE id=?1",
                [id],
                read_hit,
            )
            .ok()?;
        semantic_hits.push(item);
    }
    let mut merged = Vec::new();
    for (i, hit) in hits.iter().enumerate() {
        let exact = hit["key"].as_str()?.eq_ignore_ascii_case(query);
        let boost = semantic_hits
            .iter()
            .position(|v| v == hit)
            .map_or(0.0, |j| 1.0 / (4 + j) as f32);
        merged.push((
            if exact {
                2.0
            } else {
                1.0 / (3 + i) as f32 + boost
            },
            hit.clone(),
        ));
    }
    for (i, hit) in semantic_hits.into_iter().enumerate() {
        if !hits.iter().any(|h| h["key"] == hit["key"]) {
            merged.push((1.0 / (4 + i) as f32, hit));
        }
    }
    merged.sort_by(|a, b| b.0.total_cmp(&a.0));
    *hits = merged.into_iter().map(|(_, hit)| hit).collect();
    Some(())
}

#[test]
fn semantic_cache_survives_reopen_but_not_replacement_or_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.json");
    let save = |note: &str| {
        access(
            &path,
            &json!({"action":"remember","query":"runtime","note":note}),
        )
        .unwrap()
    };
    save("bounded execution");
    let mut db = open(&path, false).unwrap().unwrap();
    for expected in [2, 1] {
        let mut hits = Vec::new();
        augment_with(&mut db, "latency", &mut hits, |texts| {
            assert_eq!(texts.len(), expected);
            Some(vec![vec![-12; DIM]; expected])
        })
        .unwrap();
        assert_eq!(hits[0]["note"], "bounded execution");
        db = open(&path, false).unwrap().unwrap();
    }
    save("new rule");
    let mut hits = Vec::new();
    augment_with(&mut db, "latency", &mut hits, |texts| {
        assert_eq!(texts.len(), 2);
        save("replacement");
        Some(vec![vec![1; DIM]; 2])
    })
    .unwrap();
    assert!(hits.is_empty());
    augment_with(&mut db, "latency", &mut hits, |_| {
        Some(vec![vec![1; DIM]; 2])
    })
    .unwrap();
    access(&path, &json!({"action":"forget","query":"runtime"})).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM note_vectors", [], |r| r
            .get::<_, usize>(0))
            .unwrap(),
        0
    );
}
