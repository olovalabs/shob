use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::Value;
use smol::io::AsyncReadExt;

const MAX_RESPONSE: u64 = 8 * 1024 * 1024;
const MAX_COMMANDS: usize = 512;

pub(crate) struct SlashCommand {
    pub name: String,
    pub description: String,
}

pub struct Skill {
    pub name: String,
    pub description: String,
}

#[derive(Default)]
pub struct Catalog {
    pub entries: Vec<Skill>,
    pub limited: bool,
    pub(crate) commands: Vec<SlashCommand>,
}

impl Catalog {
    fn from_skills<'a>(skills: impl Iterator<Item = (&'a str, &'a Value)>) -> Self {
        let mut skills =
            skills
                .filter(|(name, _)| valid_command_name(name))
                .map(|(name, skill)| Skill {
                    name: name.to_owned(),
                    description: description(skill),
                });
        let mut entries: Vec<_> = skills.by_ref().take(MAX_COMMANDS).collect();
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        Self {
            entries,
            limited: skills.next().is_some(),
            commands: Vec::new(),
        }
    }

    fn from_listing(listing: &Value) -> Result<Self, String> {
        let skills = listing["skills"]
            .as_array()
            .ok_or("Shob did not return a skill list.")?;
        Ok(Self::from_skills(skills.iter().filter_map(|skill| {
            Some((skill["name"].as_str()?, skill))
        })))
    }

    pub fn from_commands(commands: &[Value]) -> Self {
        let mut catalog = Self::from_skills(commands.iter().filter_map(|command| {
            if command["source"] != "skill" {
                return None;
            }
            Some((command["name"].as_str()?.strip_prefix("skill:")?, command))
        }));
        catalog.commands = commands
            .iter()
            .filter_map(|command| {
                if !matches!(
                    command["source"].as_str(),
                    Some("extension" | "file" | "custom" | "mcp_prompt")
                ) {
                    return None;
                }
                let name = command["name"].as_str()?;
                if !valid_command_name(name)
                    || name == "shob-native-v1"
                    || name.starts_with("skill:")
                {
                    return None;
                }
                Some(SlashCommand {
                    name: name.to_owned(),
                    description: description(command),
                })
            })
            .take(MAX_COMMANDS)
            .collect();
        catalog.commands.sort_by(|a, b| a.name.cmp(&b.name));
        catalog.commands.dedup_by(|a, b| a.name == b.name);
        catalog
    }
}

fn description(item: &Value) -> String {
    let text = item["description"].as_str().unwrap_or_default();
    text[..text.floor_char_boundary(4096)].to_owned()
}

fn valid_command_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && !name.starts_with('/')
        && !name.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn shob_skills_dir() -> Option<std::path::PathBuf> {
    std::path::absolute(crate::paths::skills_dir())
        .ok()
        .filter(|root| root.is_dir())
}

/// Both Shob and external Pi sessions support explicit skill directories.
pub(crate) fn add_shob_skills(command: &mut Command) {
    if let Some(root) = shob_skills_dir() {
        command.arg("--skill").arg(root);
    }
}

async fn read_json(cwd: &Path, mut command: Command) -> Result<Value, String> {
    command.current_dir(cwd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let mut child = async_process::Command::from(command)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("Cannot start the Shob runtime: {error}"))?;
    let mut output = Vec::new();
    child
        .stdout
        .take()
        .expect("piped stdout")
        .take(MAX_RESPONSE + 1)
        .read_to_end(&mut output)
        .await
        .map_err(|error| format!("Cannot read Shob skills: {error}"))?;
    if output.len() as u64 > MAX_RESPONSE {
        return Err("Shob exceeded the skill list size limit.".into());
    }
    let status = child.status().await.map_err(|error| error.to_string())?;
    if !status.success() {
        return Err(format!("Shob skill discovery failed: {status}"));
    }
    serde_json::from_slice(&output).map_err(|error| format!("Invalid Shob response: {error}"))
}

async fn list_skills(cwd: &Path) -> Result<Catalog, String> {
    let mut command = smol::unblock(crate::shob_runtime::command).await?;
    command.arg("skills");
    add_shob_skills(&mut command);
    Catalog::from_listing(&read_json(cwd, command).await?)
}

pub async fn discover(cwd: &Path) -> Result<Catalog, String> {
    smol::future::race(list_skills(cwd), async {
        smol::Timer::after(Duration::from_secs(15)).await;
        Err("Shob skill discovery timed out.".into())
    })
    .await
}

pub fn mention(prompt: &str) -> bool {
    let prompt = prompt.trim_start();
    if let Some(rest) = prompt.strip_prefix("/skill:") {
        return rest.starts_with(|c: char| !c.is_whitespace());
    }
    // Shob also accepts an inline skill token unless another command owns the draft.
    if prompt.starts_with(['/', '!']) {
        return false;
    }
    if let Some(rest) = prompt.strip_prefix('$') {
        let rest = rest.strip_prefix('$').unwrap_or(rest);
        if rest.is_empty() || rest.starts_with([' ', '\t', '\n', '\r']) {
            return false;
        }
    }
    prompt.match_indices("/skill:").any(|(index, token)| {
        if !prompt[..index].ends_with(char::is_whitespace) {
            return false;
        }
        let name = prompt[index + token.len()..]
            .split(char::is_whitespace)
            .next()
            .unwrap();
        !name.is_empty()
            && name.split_once('/').is_none_or(|(prefix, name)| {
                !prefix.is_empty() && !name.is_empty() && !name.contains('/')
            })
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_user_visible_omp_discovery_commands_are_retained() {
        let input = [
            json!({"name":"shob-native-v1","source":"extension"}),
            json!({"name":"check","source":"file","description":"Run checks"}),
            json!({"name":"check","source":"extension"}),
            json!({"name":"docs","source":"mcp_prompt"}),
            json!({"name":"review","source":"custom"}),
            json!({"name":"skill:debug","source":"skill"}),
            json!({"name":"invalid\ncommand","source":"file"}),
            json!({"name":"security","source":"builtin"}),
        ];
        let catalog = Catalog::from_commands(&input);
        assert_eq!(catalog.entries.len(), 1);
        assert_eq!(catalog.entries[0].name, "debug");
        let names: Vec<_> = catalog.commands.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["check", "docs", "review"]);
        assert_eq!(catalog.commands[0].description, "Run checks");
    }

    #[test]
    fn skill_listing_preserves_qualified_names_without_a_command_prefix() {
        let catalog = Catalog::from_listing(&json!({"skills": [
            {"name":"native/debug", "description":"Debug a program", "source":"native:project"},
            {"name":"bad name", "source":"custom:user"}
        ]}))
        .unwrap();
        assert_eq!(catalog.entries.len(), 1);
        assert_eq!(catalog.entries[0].name, "native/debug");
        assert_eq!(catalog.entries[0].description, "Debug a program");
    }

    #[test]
    fn inline_skill_tokens_are_not_commands_inside_another_command() {
        assert!(mention("help /skill:native/debug please"));
        assert!(mention("  /skill:debug"));
        assert!(!mention("help /skill:native/debug/file"));
        assert!(!mention("help path/skill:debug"));
        assert!(!mention("/model /skill:debug"));
        assert!(!mention("!echo /skill:debug"));
        assert!(!mention("$ echo /skill:debug"));
        assert!(!mention("help /skill: please"));
    }
}
