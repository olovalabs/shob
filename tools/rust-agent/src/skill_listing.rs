use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, bail};
use engine_cli::{config, resource_dirs};
use serde_json::json;
use tools::{ExecutionEnv, OsExecutionEnv};

// The desktop displays 512 skills; one extra entry signals truncation.
const LIST_LIMIT: usize = 513;
const DESCRIPTION_LIMIT: usize = 4096;

pub(crate) fn run(args: impl IntoIterator<Item = OsString>) -> Result<()> {
    let mut args = args.into_iter();
    let explicit = match args.next() {
        None => None,
        Some(flag) if flag == "--skill" => match (args.next(), args.next()) {
            (Some(path), None) if !path.is_empty() && path != "--skill" => {
                Some(PathBuf::from(path))
            }
            _ => bail!("usage: shob-rust-agent skills [--skill PATH]"),
        },
        _ => bail!("usage: shob-rust-agent skills [--skill PATH]"),
    };
    let cwd = std::env::current_dir()?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let skills: Vec<_> = runtime
        .block_on(discover(&cwd, explicit.as_deref()))
        .into_iter()
        .map(|(name, description)| json!({"name":name,"description":description}))
        .collect();
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &json!({"skills":skills}))?;
    stdout.write_all(b"\n")?;
    Ok(())
}

pub(crate) async fn discover(cwd: &Path, explicit: Option<&Path>) -> Vec<(String, String)> {
    let mut roots = if config::project_trust_decision(cwd)
        .ok()
        .flatten()
        .unwrap_or(true)
    {
        resource_dirs::skill_dirs(cwd)
    } else {
        resource_dirs::global_skill_dirs()
    };
    roots.extend(explicit.map(|path| cwd.join(path)));
    let env: Arc<dyn ExecutionEnv> = Arc::new(OsExecutionEnv::with_cwd(cwd.to_owned()));
    resource_dirs::load_skills_with_precedence(&env, &roots)
        .await
        .skills
        .into_iter()
        .filter(|skill| {
            !skill.name.is_empty()
                && skill.name.len() <= 256
                && !skill
                    .name
                    .chars()
                    .any(|ch| ch.is_whitespace() || ch.is_control())
        })
        .take(LIST_LIMIT)
        .map(|mut skill| {
            skill
                .description
                .truncate(skill.description.floor_char_boundary(DESCRIPTION_LIMIT));
            (skill.name, skill.description)
        })
        .collect()
}
