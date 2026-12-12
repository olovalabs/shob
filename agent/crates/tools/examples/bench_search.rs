//! From agent/, with rg and bgrep on PATH:
//! cargo run --locked --release -p tools --example bench_search -- /path/to/shob 31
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
    let root =
        PathBuf::from(args.next().ok_or("expected Shob source directory")?).canonicalize()?;
    let samples = args
        .next()
        .map(|s| s.parse::<usize>())
        .transpose()?
        .unwrap_or(31);
    if !(1..=200).contains(&samples) || !root.join("src/agent_bridge.rs").is_file() {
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
