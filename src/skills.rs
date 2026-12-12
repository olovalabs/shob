use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::Value;
use smol::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

const MAX_RESPONSE: u64 = 8 * 1024 * 1024;
const MAX_COMMANDS: usize = 512;

pub struct Skill {
    pub name: String,
    pub description: String,
}

#[derive(Default)]
pub struct Catalog {
    pub entries: Vec<Skill>,
    pub limited: bool,
}

impl Catalog {
    pub fn from_commands(commands: &[Value]) -> Self {
        let mut skills = commands.iter().filter_map(|command| {
            if command["source"] != "skill" {
                return None;
            }
            let name = command["name"].as_str()?.strip_prefix("skill:")?;
            if name.is_empty() || name.chars().any(char::is_whitespace) {
                return None;
            }
            let description = command["description"].as_str().unwrap_or_default();
            Some(Skill {
                name: name.to_owned(),
                description: description[..description.floor_char_boundary(4096)].to_owned(),
            })
        });
        let mut entries: Vec<_> = skills.by_ref().take(MAX_COMMANDS).collect();
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        Self {
            entries,
            limited: skills.next().is_some(),
        }
    }
}

/// Keep existing Shob installations visible alongside Pi's own skill locations.
pub(crate) fn add_shob_skills(command: &mut Command) {
    if let Ok(root) = std::path::absolute(crate::paths::skills_dir())
        && root.is_dir()
    {
        command.arg("--skill").arg(root);
    }
}

pub async fn discover(cwd: &Path) -> Result<Catalog, String> {
    let mut command = Command::new(crate::pi_runtime::binary()?);
    // Let Pi decide project trust and package resources, without running extensions or MCP.
    command.current_dir(cwd).args([
        "--mode",
        "rpc",
        "--no-session",
        "--no-extensions",
        "--no-mcp",
        "--no-tools",
        "--no-prompt-templates",
        "--no-context-files",
        "--no-themes",
    ]);
    add_shob_skills(&mut command);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let mut child = async_process::Command::from(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("Cannot start Pi: {error}"))?;
    let exchange = async {
        let mut stdin = child.stdin.take().expect("piped stdin");
        let mut stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        stdin
            .write_all(b"{\"type\":\"get_commands\",\"id\":\"skills\"}\n")
            .await
            .map_err(|_| "Cannot request Pi skills")?;
        let mut line = Vec::new();
        loop {
            line.clear();
            (&mut stdout)
                .take(MAX_RESPONSE)
                .read_until(b'\n', &mut line)
                .await
                .map_err(|_| "Cannot read Pi skills")?;
            if line.last() != Some(&b'\n') {
                return Err("Pi exited or exceeded the command list size limit.".into());
            }
            let reply: Value = serde_json::from_slice(&line).map_err(|_| "Invalid Pi response")?;
            if reply["type"] != "response" || reply["id"] != "skills" {
                continue;
            }
            drop(stdin);
            let commands = reply["data"]["commands"]
                .as_array()
                .ok_or("Pi did not return a command list.")?;
            let catalog = Catalog::from_commands(commands);
            child.status().await.map_err(|_| "Cannot wait for Pi")?;
            return Ok(catalog);
        }
    };
    smol::future::race(exchange, async {
        smol::Timer::after(Duration::from_secs(15)).await;
        Err("Pi skill discovery timed out.".into())
    })
    .await
}

pub fn mention(prompt: &str) -> bool {
    prompt
        .strip_prefix("/skill:")
        .is_some_and(|rest| rest.starts_with(|c: char| !c.is_whitespace()))
}

pub fn title(name: &str) -> String {
    let mut title = String::with_capacity(name.len());
    for part in name.split('-').filter(|part| !part.is_empty()) {
        if !title.is_empty() {
            title.push(' ');
        }
        let mut chars = part.chars();
        title.push(chars.next().unwrap().to_ascii_uppercase());
        title.push_str(chars.as_str());
    }
    title
}
