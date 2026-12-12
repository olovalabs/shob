//! From agent/, with rg and bgrep on PATH:
//! cargo run --locked --release -p tools --example bench_search -- /path/to/shob 31
//! cargo run --locked --release -p tools --example bench_search -- --synthetic 31
//! Use a clean source export. Times tool execution including capture but not the
//! provider, approval, checkpoints, or UI. Reject incomplete or unequal results.
use std::{path::PathBuf, sync::Arc, time::Instant};

use agent::types::TextContentOrImage;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use tools::{create_bash_tool, create_grep_tool, ExecutionToolContext, OsExecutionEnv};

fn normalize(text: &str, mode: &str, native: bool) -> Vec<String> {
    let mut rows: Vec<_> = text
        .lines()
        .map(|line| {
            if native || mode == "files" {
                return line.strip_prefix("./").unwrap_or(line).to_owned();
            }
            // Shob inserts one space after the final field separator.
            let line = line.strip_prefix("./").unwrap_or(line);
            let (file, rest) = line.split_once(':').expect("file:result");
            if mode == "count" {
                format!("{file}: {rest}")
            } else {
                let (number, content) = rest.split_once(':').expect("line:content");
                format!("{file}:{number}: {content}")
            }
        })
        .collect();
    rows.sort_unstable();
    rows
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let root = args
        .next()
        .ok_or("expected Shob source directory or --synthetic")?;
    let samples = args
        .next()
        .map(|s| s.parse::<usize>())
        .transpose()?
        .unwrap_or(31);
    if !(1..=200).contains(&samples) {
        return Err("expected 1..=200 samples".into());
    }
    if root == "--synthetic" {
        return synthetic(samples).await;
    }
    let root = PathBuf::from(root).canonicalize()?;
    if !root.join("src/agent_bridge.rs").is_file() {
        return Err("expected Shob source directory and 1..=200 samples".into());
    }
    println!("case,engine,rows,samples,p50_ms,p95_ms");
    for (case, directory, mode, pattern, literal) in [
        (
            "desktop_literal",
            "src",
            "content",
            "SHOB_STREAM_TIMINGS",
            true,
        ),
        ("rare_literal", ".", "content", "ToolExecutionBarrier", true),
        ("literal", ".", "content", "ShellExecOptions", true),
        ("regex", ".", "content", r"fn\s+\w*shell\w*\(", false),
        ("files", ".", "files", r"async\s+fn", false),
        ("count", ".", "count", "CancellationToken", true),
    ] {
        let env = Arc::new(OsExecutionEnv::with_cwd(
            root.join(directory).canonicalize()?,
        ));
        let context = ExecutionToolContext::new(env, None);
        let grep = create_grep_tool(&context, None);
        let bash = create_bash_tool(&context, None);
        let flag = match mode {
            "files" => "-l",
            "count" => "-c",
            _ => "-Hn",
        };
        let shell = |name: &str| {
            let fixed = if literal { "-F" } else { "" };
            json!({"command": format!("{name} --no-config --hidden --color never --no-heading -g '*.rs' {flag} {fixed} -- '{pattern}' .")})
        };
        let engines = [
            (
                "native",
                grep,
                json!({"pattern": pattern, "glob":"*.rs", "literal":literal, "mode":mode, "limit":10000}),
            ),
            ("rg", bash.clone(), shell("rg")),
            ("bgrep", bash, shell("bgrep")),
        ];
        let mut timings = [vec![], vec![], vec![]];
        let mut reference = None;
        for round in 0..samples + 3 {
            for step in 0..engines.len() {
                let i = (round + step) % engines.len();
                let (name, tool, params) = &engines[i];
                let params = params.clone();
                let start = Instant::now();
                let result = tool
                    .execute("search", params, CancellationToken::new(), Arc::new(|_| {}))
                    .await?;
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                let [TextContentOrImage::Text(block)] = result.content.as_slice() else {
                    return Err("expected a single text result".into());
                };
                if !result.details["truncation"].is_null()
                    || (i == 0 && result.details["search_complete"] != true)
                    || result.details["lines_truncated"] == true
                    || (i != 0 && result.details["exit_code"] != 0)
                {
                    return Err(format!(
                        "{case}/{name}: incomplete result: {}",
                        block.text.chars().take(160).collect::<String>()
                    )
                    .into());
                }
                let rows = normalize(&block.text, mode, i == 0);
                if let Some(expected) = &reference {
                    if &rows != expected {
                        return Err(
                            format!("{case}/{name}: results differ from native grep").into()
                        );
                    }
                } else {
                    reference = Some(rows);
                }
                if round >= 3 {
                    timings[i].push(elapsed);
                }
            }
        }
        let rows = reference.unwrap().len();
        for ((name, _, _), mut times) in engines.into_iter().zip(timings) {
            times.sort_by(f64::total_cmp);
            let p50 = times[samples.div_ceil(2) - 1];
            let p95 = times[(samples * 95).div_ceil(100) - 1];
            println!("{case},{name},{rows},{samples},{p50:.3},{p95:.3}");
        }
    }
    Ok(())
}

// More than 16 MiB of matching text. For a hit, scanned_files counts the ordered
// walker (row plus lookahead), not any read-ahead by the optional bgrep probe.
async fn synthetic(samples: usize) -> Result<(), Box<dyn std::error::Error>> {
    use tools::InMemoryExecutionEnv;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let memory = Arc::new(InMemoryExecutionEnv::with_cwd(root.into()));
    let line = format!("needle {}\r\n", "x".repeat(4087));
    for i in 0..5000 {
        let path = root.join(format!("{i:04}.txt"));
        std::fs::write(&path, &line)?;
        if i < 32 {
            memory
                .seed_file(&path.to_string_lossy(), line.as_bytes().to_vec())
                .await;
        }
    }
    let native = create_grep_tool(
        &ExecutionToolContext::new(Arc::new(OsExecutionEnv::with_cwd(root.into())), None),
        None,
    );
    let memory = create_grep_tool(&ExecutionToolContext::new(memory, None), None);
    println!("case,samples,scanned_files,p50_ms,p95_ms");
    let mut failures = 0;
    for (case, tool, pattern, offset) in [
        ("virtual_first", memory, "needle", 0),
        ("native_miss", native.clone(), "absent", 0),
        ("native_first", native.clone(), "needle", 0),
        ("native_next", native, "needle", 1),
    ] {
        let mut times = vec![];
        let mut scanned = 0;
        for round in 0..samples + 3 {
            let params = json!({"pattern":pattern, "literal":true, "limit":1, "offset":offset});
            let start = Instant::now();
            let result = tool
                .execute("search", params, CancellationToken::new(), Arc::new(|_| {}))
                .await;
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            let result = match result {
                Ok(result) => result,
                Err(error) => {
                    eprintln!("{case}: {error}");
                    failures += 1;
                    break;
                }
            };
            let [TextContentOrImage::Text(block)] = result.content.as_slice() else {
                return Err("expected one text result".into());
            };
            scanned = result.details["scanned_files"]
                .as_u64()
                .ok_or("missing file count")?;
            if pattern == "absent" {
                assert_eq!(block.text, "No matches found");
                assert_eq!(scanned, 5000);
                assert_eq!(result.details["search_complete"], true);
            } else {
                assert!(block
                    .text
                    .starts_with(&format!("{offset:04}.txt:1: needle ")));
                assert_eq!(result.details["next_offset"], offset + 1);
                assert_eq!(result.details["returned_matches"], 1);
                assert_eq!(result.details["search_complete"], false);
            }
            if round >= 3 {
                times.push(elapsed);
            }
        }
        if times.len() == samples {
            times.sort_by(f64::total_cmp);
            let p50 = times[samples.div_ceil(2) - 1];
            let p95 = times[(samples * 95).div_ceil(100) - 1];
            println!("{case},{samples},{scanned},{p50:.3},{p95:.3}");
        }
    }
    if failures != 0 {
        return Err(format!("{failures} incomplete benchmark cases").into());
    }
    Ok(())
}
