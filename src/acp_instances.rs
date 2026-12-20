use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, LazyLock};

use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};

use crate::acp_agents::{self, Agent, DictationCleanup};

pub(crate) mod cli;

pub(crate) const MAX_INSTANCES: usize = 128;
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const PREFIX: &str = "acp-instance-";

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
pub(crate) struct Launch {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct Instance {
    pub id: String,
    pub name: String,
    pub launch: Launch,
    pub registry_id: Option<String>,
    pub version: Option<String>,
}

pub(crate) fn registry_key(id: &str) -> &str {
    match id {
        "grok-build" => "grok",
        "factory-droid" => "droid",
        "opencode-v2" => "opencode",
        "muse-code" => "muse",
        id => id.strip_suffix("-acp").unwrap_or(id),
    }
}

impl Instance {
    pub(crate) fn agent(&self) -> Agent<'_> {
        let key = self.registry_id.as_deref().map(registry_key);
        let featured = acp_agents::AGENTS.iter().find(|agent| {
            key == agent.id.strip_prefix("acp-") || self.launch.command == agent.command
        });
        Agent {
            id: &self.id,
            name: &self.name,
            command: &self.launch.command,
            launch: Some(&self.launch),
            args: &[],
            login: "",
            icon: featured.map_or("icons/terminal.svg", |agent| agent.icon),
            adapter: false,
            dictation_cleanup: DictationCleanup::Unavailable,
            auth: featured.map_or(&[], |agent| agent.auth),
        }
    }
}

#[derive(Clone)]
pub(crate) enum Target {
    Featured(&'static Agent<'static>),
    Configured(Arc<Vec<Instance>>, usize),
}

impl Target {
    pub(crate) fn resolve(id: &str) -> Option<Self> {
        if !id.starts_with(PREFIX) {
            return acp_agents::by_id(id).map(Self::Featured);
        }
        let instances = list();
        let index = instances.iter().position(|instance| instance.id == id)?;
        Some(Self::Configured(instances, index))
    }

    pub(crate) fn agent(&self) -> Agent<'_> {
        match self {
            Self::Featured(agent) => **agent,
            Self::Configured(instances, index) => instances[*index].agent(),
        }
    }
}

pub(crate) fn reserved(id: &str) -> bool {
    id.starts_with(PREFIX) || acp_agents::by_id(id).is_some()
}

static INSTANCES: LazyLock<RwLock<Arc<Vec<Instance>>>> = LazyLock::new(Default::default);
static WRITE: Mutex<()> = Mutex::new(());

pub(crate) fn list() -> Arc<Vec<Instance>> {
    INSTANCES.read().clone()
}

fn validate(entries: &[Instance]) -> Result<(), String> {
    if entries.len() > MAX_INSTANCES {
        return Err(format!(
            "At most {MAX_INSTANCES} ACP instances are supported."
        ));
    }
    let mut ids = HashSet::new();
    for instance in entries {
        if !instance.id.strip_prefix(PREFIX).is_some_and(|id| {
            !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
        }) || !ids.insert(&instance.id)
        {
            return Err("Invalid or duplicate ACP instance ID.".into());
        }
        if instance.name.trim().is_empty()
            || instance.name.len() > 256
            || instance.name.contains(char::is_control)
        {
            return Err("Enter an agent name of up to 256 bytes.".into());
        }
        let Launch { command, args, env } = &instance.launch;
        if command.trim().is_empty()
            || command.contains(['\0', '\n', '\r'])
            || (!Path::new(command).is_absolute()
                && (command.contains(['/', '\\']) || matches!(command.as_str(), "." | "..")))
        {
            return Err("Enter an executable name or an absolute path.".into());
        }
        if args.len() > 256 || args.iter().any(|arg| arg.contains('\0')) {
            return Err("Enter at most 256 arguments without NUL characters.".into());
        }
        if env.len() > 256
            || env.iter().any(|(key, value)| {
                key.trim().is_empty() || key.contains(['=', '\0']) || value.contains('\0')
            })
        {
            return Err("Invalid ACP environment variables (maximum 256).".into());
        }
    }
    Ok(())
}

fn read(path: &Path) -> Result<Vec<Instance>, String> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("ACP configuration exceeds 2 MiB.".into());
    }
    let entries: Vec<Instance> = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Invalid ACP configuration at line {}.", e.line()))?;
    validate(&entries)?;
    Ok(entries)
}

fn path() -> std::path::PathBuf {
    crate::paths::config_dir().join("acp-instances.json")
}

pub(crate) fn load() {
    match read(&path()) {
        Ok(entries) => {
            cli::sync(&[], &entries);
            *INSTANCES.write() = Arc::new(entries);
        }
        Err(error) => eprintln!("Cannot load ACP instances: {error}"),
    }
}

fn change(path: &Path, id: &str, replacement: Option<Instance>) -> Result<Vec<Instance>, String> {
    let mut entries = read(path)?;
    match replacement {
        Some(mut instance) if id.is_empty() => {
            instance.id = crate::paths::uid("acp-instance");
            entries.push(instance);
        }
        item => {
            let index = entries
                .iter()
                .position(|item| item.id == id)
                .ok_or("ACP instance no longer exists.")?;
            if let Some(instance) = item {
                entries[index] = instance;
            } else {
                entries.remove(index);
            }
        }
    }
    validate(&entries)?;
    let bytes = serde_json::to_vec_pretty(&entries).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("ACP configuration exceeds 2 MiB.".into());
    }
    let parent = path.parent().unwrap();
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    file.write_all(&bytes)
        .and_then(|()| file.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.error.to_string())?;
    Ok(entries)
}

fn update(id: &str, replacement: Option<Instance>) -> Result<(), String> {
    let _guard = WRITE.lock();
    let entries = change(&path(), id, replacement)?;
    cli::sync(&list(), &entries);
    *INSTANCES.write() = Arc::new(entries);
    Ok(())
}

pub(crate) fn save(instance: Instance) -> Result<(), String> {
    update(&instance.id.clone(), Some(instance))
}

pub(crate) fn remove(id: &str) -> Result<(), String> {
    update(id, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_accounts_survive_edits_and_removal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agents.json");
        let make = |name: &str| Instance {
            name: name.into(),
            launch: Launch {
                command: "agent".into(),
                args: vec!["--account".into(), name.into()],
                env: BTreeMap::from([("PROFILE".into(), name.into())]),
            },
            ..Default::default()
        };
        let first = change(&path, "", Some(make("one"))).unwrap().remove(0);
        let mut second = change(&path, "", Some(make("two"))).unwrap().remove(1);
        assert_ne!(first.id, second.id);
        second.name = "edited".into();
        change(&path, &second.id, Some(second.clone())).unwrap();
        assert_eq!(read(&path).unwrap(), [first.clone(), second.clone()]);
        change(&path, &first.id, None).unwrap();
        let mut bad = make("invalid");
        bad.launch.command = "./agent".into();
        assert!(change(&path, "", Some(bad)).is_err());
        assert_eq!(read(&path).unwrap(), [second]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        }
    }
}
