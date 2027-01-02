use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

const MAX_FILE: u64 = 256 * 1024;
pub const PAGE: usize = 16;

fn document(path: &Path) -> Result<Value> {
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(json!({})),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        metadata.is_file(),
        "MCP configuration is not a regular file"
    );
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_FILE,
        "MCP configuration exceeds 256 KiB"
    );
    let value: Value =
        jsonc_parser::parse_to_serde_value(std::str::from_utf8(&bytes)?, &Default::default())
            .map_err(|_| anyhow::anyhow!("Invalid MCP configuration"))?;
    ensure!(value.is_object(), "Invalid MCP configuration object");
    ensure!(
        value.get("mcpServers").is_none_or(Value::is_object),
        "Invalid MCP server map"
    );
    Ok(value)
}

pub struct Entry {
    pub project: bool,
    pub config: Value,
    pub enabled: bool,
    pub revision: String,
}

pub struct Config {
    user: PathBuf,
    project: Option<PathBuf>,
}

fn safe_project_dir(cwd: &Path) -> bool {
    match cwd.join(".shob").symlink_metadata() {
        Ok(meta) => meta.is_dir(),
        Err(error) => error.kind() == ErrorKind::NotFound,
    }
}

impl Config {
    pub fn new(cwd: &Path) -> Result<Self> {
        let trust = engine_cli::config::project_trust_decision(cwd)
            .ok()
            .flatten();
        Ok(Self {
            user: engine_cli::config::agent_dir()?.join("mcp.json"),
            project: (trust != Some(false) && safe_project_dir(cwd))
                .then(|| cwd.join(".shob/mcp.json")),
        })
    }

    pub fn allows_project(&self) -> bool {
        self.project.is_some()
    }

    pub fn inventory(&self) -> Result<BTreeMap<String, Entry>> {
        let user = document(&self.user)?;
        let project = self.project.as_deref().map(document).transpose()?;
        let mut entries = BTreeMap::new();
        for (project, doc) in [(false, Some(&user)), (true, project.as_ref())] {
            if let Some(servers) = doc.and_then(|doc| doc["mcpServers"].as_object()) {
                ensure!(servers.len() <= 128, "Too many configured MCP servers");
                for (name, config) in servers {
                    if !valid_name(name) || !config.is_object() {
                        continue;
                    }
                    let listed = |list: &str| {
                        user[list]
                            .as_array()
                            .is_some_and(|values| values.iter().any(|value| value == name))
                    };
                    let platform_allowed = config["platforms"].as_array().is_none_or(|platforms| {
                        let system = match std::env::consts::OS {
                            "windows" => "win32",
                            "macos" => "darwin",
                            other => other,
                        };
                        platforms.iter().any(|platform| platform == system)
                    });
                    let enabled = !listed("disabledServers")
                        && (listed("enabledServers")
                            || (config["enabled"] != false && platform_allowed));
                    let revision = format!(
                        "{:x}",
                        Sha256::digest(serde_json::to_vec(&(name, project, enabled, config))?)
                    );
                    entries.insert(
                        name.clone(),
                        Entry {
                            project,
                            enabled,
                            config: config.clone(),
                            revision,
                        },
                    );
                }
            }
        }
        Ok(entries)
    }

    pub fn edit(&self, action: &str, params: &Value) -> Result<()> {
        let name = params["id"]
            .as_str()
            .filter(|name| valid_name(name))
            .context("Invalid MCP server name")?;
        let directory = self
            .user
            .parent()
            .context("Missing MCP configuration directory")?;
        fs::create_dir_all(directory)?;
        let guard = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(directory.join(".shob-mcp.lock"))?;
        guard
            .try_lock()
            .context("Another process is editing MCP configuration")?;
        let entries = self.inventory()?;
        let file = if action == "mcpAdd" {
            ensure!(
                !entries.contains_key(name),
                "A server with this name already exists"
            );
            match params["scope"].as_str() {
                Some("user") => &self.user,
                Some("project") => self
                    .project
                    .as_ref()
                    .context("Project MCP configuration is not available")?,
                _ => bail!("Invalid server scope"),
            }
        } else {
            let current = select(&entries, params)?;
            if current.project {
                self.project.as_ref().unwrap()
            } else {
                &self.user
            }
        };
        if matches!(action, "mcpEnable" | "mcpDisable") {
            let mut user = document(&self.user)?;
            for list in ["enabledServers", "disabledServers"] {
                let mut names = user[list].as_array().cloned().unwrap_or_default();
                names.retain(|item| item != name);
                if (action == "mcpEnable") == (list == "enabledServers") {
                    names.push(json!(name));
                }
                user[list] = Value::Array(names);
            }
            return save(&self.user, &user);
        }
        let mut doc = document(file)?;
        let servers = doc
            .as_object_mut()
            .unwrap()
            .entry("mcpServers")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .unwrap();
        match action {
            "mcpAdd" | "mcpEdit" => {
                let next = from_form(params, servers.get(name))?;
                servers.insert(name.to_owned(), next);
            }
            "mcpRemove" => {
                servers.remove(name);
            }
            _ => bail!("Unsupported MCP configuration action"),
        }
        save(file, &doc)
    }
}

fn save(path: &Path, doc: &Value) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(doc)?;
    ensure!(
        bytes.len() as u64 <= MAX_FILE,
        "MCP configuration exceeds 256 KiB"
    );
    let dir = path
        .parent()
        .context("Missing MCP configuration directory")?;
    fs::create_dir_all(dir)?;
    ensure!(
        dir.symlink_metadata()?.is_dir(),
        "MCP configuration directory is not a regular directory"
    );
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    staged.write_all(&bytes)?;
    staged.write_all(b"\n")?;
    staged.as_file().sync_all()?;
    staged.persist(path)?;
    Ok(())
}

pub fn select<'a>(entries: &'a BTreeMap<String, Entry>, params: &Value) -> Result<&'a Entry> {
    let name = params["id"].as_str().context("Choose an MCP server")?;
    entries
        .get(name)
        .filter(|entry| params["revision"] == entry.revision)
        .context("MCP server changed. Refresh and try again.")
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name == name.trim()
        && !matches!(name, "__proto__" | "constructor" | "prototype")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_. ".contains(&byte))
}

pub fn secure_url(input: &str) -> Result<url::Url> {
    let url = url::Url::parse(input).map_err(|_| anyhow::anyhow!("Invalid MCP endpoint URL"))?;
    let local = match url.host() {
        Some(url::Host::Domain("localhost")) => true,
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        _ => false,
    };
    ensure!(
        url.host().is_some()
            && (url.scheme() == "https" || (url.scheme() == "http" && local))
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "Use HTTPS or loopback HTTP without credentials, a query or a fragment"
    );
    Ok(url)
}

fn from_form(params: &Value, current: Option<&Value>) -> Result<Value> {
    let transport = params["transport"]
        .as_str()
        .filter(|value| matches!(*value, "stdio" | "http" | "sse"))
        .context("Choose stdio, HTTP or SSE")?;
    let endpoint = params["endpoint"].as_str().unwrap_or_default().trim();
    let extra = params["extra"].as_str().unwrap_or_default().trim();
    let mut config = if endpoint.is_empty() {
        current
            .filter(|entry| transport_name(entry) == transport)
            .cloned()
            .context("Enter an executable or URL")?
    } else {
        ensure!(
            endpoint.len() <= 2048
                && !endpoint.contains("${")
                && !endpoint.chars().any(char::is_control),
            "Invalid literal MCP endpoint"
        );
        let mut config = Map::new();
        config.insert("type".into(), json!(transport));
        if transport == "stdio" {
            config.insert("command".into(), json!(endpoint));
        } else {
            config.insert("url".into(), json!(secure_url(endpoint)?.as_str()));
        }
        if let Some(current) = current {
            for field in ["enabled", "timeout", "platforms"] {
                if let Some(value) = current.get(field) {
                    config.insert(field.into(), value.clone());
                }
            }
        }
        Value::Object(config)
    };
    if transport == "stdio" {
        if !extra.is_empty() {
            ensure!(extra.len() <= 4096, "MCP command arguments are too long");
            let args: Vec<String> =
                serde_json::from_str(extra).context("Enter a JSON list of arguments")?;
            ensure!(
                args.len() <= 64
                    && args
                        .iter()
                        .all(|arg| !arg.chars().any(char::is_control) && !arg.contains("${")),
                "Invalid MCP command arguments"
            );
            config["args"] = json!(args);
        }
    } else {
        if !extra.is_empty() || params["clearAuth"] == "true" {
            let object = config.as_object_mut().unwrap();
            object.remove("oauth");
            object.remove("auth");
            if let Some(headers) = object.get_mut("headers").and_then(Value::as_object_mut) {
                headers.retain(|name, _| !name.eq_ignore_ascii_case("authorization"));
            }
            if !extra.is_empty() {
                ensure!(
                    valid_env_name(extra) && std::env::var_os(extra).is_some(),
                    "Enter an existing environment variable name for Authorization"
                );
                if config["headers"].is_null() {
                    config["headers"] = json!({});
                }
                ensure!(config["headers"].is_object(), "Invalid MCP headers");
                config["headers"]["Authorization"] = json!(extra);
            }
        }
        let client = params["clientId"].as_str().unwrap_or_default();
        let scope = params["scopes"].as_str().unwrap_or_default();
        if !client.is_empty() || !scope.is_empty() {
            ensure!(
                client.len() <= 256
                    && client
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
                    && scope.len() <= 512
                    && scope.bytes().all(|b| b.is_ascii_graphic() || b == b' '),
                "Invalid OAuth client ID or scope"
            );
            if !client.is_empty() {
                config["oauth"] = json!({"clientId":client});
            }
            if !scope.is_empty() {
                config["oauth"]["scope"] = json!(scope);
            }
        }
    }
    if let Some(timeout) = params["timeout"].as_str().filter(|value| !value.is_empty()) {
        let timeout = timeout
            .parse::<u64>()
            .ok()
            .filter(|timeout| *timeout <= 3_600_000)
            .context("Invalid MCP timeout")?;
        config["timeout"] = json!(timeout);
    }
    config["instructions"] = json!(params["instructions"] != "false");
    config["requestIdFormat"] = json!(if params["requestIds"] == "string" {
        "string"
    } else {
        "number"
    });
    Ok(config)
}

pub fn transport_name(config: &Value) -> &str {
    config["type"].as_str().unwrap_or_else(|| {
        if config["url"].is_string() {
            "http"
        } else {
            "stdio"
        }
    })
}

pub fn valid_env_name(value: &str) -> bool {
    let mut bytes = value.bytes();
    value.len() <= 128
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_uppercase() || b == b'_')
        && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}
