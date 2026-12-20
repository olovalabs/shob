use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(crate) const PI_ID: &str = "acp-pi";
pub(crate) const OMP_ID: &str = "acp-omp";
pub(crate) const OPENCODE_ID: &str = "acp-opencode";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DictationCleanup {
    Unavailable,
    PiRpc,
    WorkerRpc,
    OpenCodeAcp,
}

#[derive(Clone, Copy)]
pub(crate) struct Agent<'a> {
    pub(crate) id: &'a str,
    pub(crate) name: &'a str,
    pub(crate) command: &'a str,
    pub(crate) launch: Option<&'a crate::acp_instances::Launch>,
    pub(crate) args: &'static [&'static str],
    pub(crate) login: &'static str,
    pub(crate) icon: &'static str,
    pub(crate) adapter: bool,
    pub(crate) dictation_cleanup: DictationCleanup,
    pub(crate) auth: &'static [(&'static str, &'static [&'static str])],
}

pub(crate) static AGENTS: [Agent<'static>; 13] = [
    Agent {
        id: OPENCODE_ID,
        name: "OpenCode",
        command: "opencode",
        args: &["acp"],
        login: "opencode auth login",
        icon: "icons/acp/opencode.svg",
        launch: None,
        adapter: false,
        dictation_cleanup: DictationCleanup::OpenCodeAcp,
        auth: &[],
    },
    Agent {
        id: "acp-antigravity",
        name: "Antigravity CLI",
        command: "agy",
        args: &["acp"],
        login: "agy",
        icon: "icons/acp/antigravity.svg",
        launch: None,
        adapter: false,
        dictation_cleanup: DictationCleanup::Unavailable,
        auth: &[("gemini-api-key", &["GEMINI_API_KEY"])],
    },
    Agent {
        id: "acp-codex",
        name: "Codex",
        command: "codex-acp",
        args: &[],
        login: "codex login",
        icon: "icons/acp/openai-codex.svg",
        launch: None,
        adapter: true,
        dictation_cleanup: DictationCleanup::Unavailable,
        auth: &[],
    },
    Agent {
        id: "acp-claude",
        name: "Claude Code",
        command: "claude-agent-acp",
        args: &[],
        login: "claude auth login",
        icon: "icons/acp/claudeai.svg",
        launch: None,
        adapter: true,
        dictation_cleanup: DictationCleanup::Unavailable,
        auth: &[],
    },
    Agent {
        id: "acp-cursor",
        name: "Cursor",
        command: "cursor-agent",
        args: &["acp"],
        login: "cursor-agent login",
        icon: "icons/acp/cursor-ai.svg",
        launch: None,
        adapter: false,
        dictation_cleanup: DictationCleanup::Unavailable,
        auth: &[],
    },
    Agent {
        id: "acp-devin",
        name: "Devin",
        command: "devin",
        args: &["acp"],
        login: "devin auth login",
        icon: "icons/acp/devin.svg",
        launch: None,
        adapter: false,
        dictation_cleanup: DictationCleanup::Unavailable,
        auth: &[
            ("windsurf-api-key", &["WINDSURF_API_KEY"]),
            ("cached_token", &[]),
        ],
    },
    Agent {
        id: "acp-grok",
        name: "Grok",
        command: "grok",
        args: &[
            "--permission-mode",
            "default",
            "agent",
            "--no-leader",
            "stdio",
        ],
        login: "grok login",
        icon: "icons/acp/grok.svg",
        launch: None,
        adapter: false,
        dictation_cleanup: DictationCleanup::Unavailable,
        auth: &[
            ("xai.api_key", &["XAI_API_KEY", "GROK_CODE_XAI_API_KEY"]),
            ("cached_token", &[]),
        ],
    },
    Agent {
        id: "acp-droid",
        name: "Factory Droid",
        command: "droid",
        args: &["exec", "--output-format", "acp"],
        login: "droid",
        icon: "icons/acp/factory.svg",
        launch: None,
        adapter: false,
        dictation_cleanup: DictationCleanup::Unavailable,
        auth: &[("factory-api-key", &["FACTORY_API_KEY"])],
    },
    Agent {
        id: PI_ID,
        name: "Pi",
        command: "pi",
        args: &[],
        login: "pi",
        icon: "icons/acp/pi.svg",
        launch: None,
        adapter: false,
        dictation_cleanup: DictationCleanup::PiRpc,
        auth: &[],
    },
    Agent {
        id: OMP_ID,
        name: "Oh My Pi",
        command: "omp",
        args: &["acp"],
        login: "omp",
        icon: "icons/acp/omp.svg",
        launch: None,
        adapter: false,
        dictation_cleanup: DictationCleanup::WorkerRpc,
        auth: &[("agent", &[])],
    },
    Agent {
        id: "acp-kiro",
        name: "Kiro CLI",
        command: "kiro-cli",
        args: &["acp"],
        login: "kiro-cli login",
        icon: "icons/editors/kiro.svg",
        launch: None,
        adapter: false,
        dictation_cleanup: DictationCleanup::Unavailable,
        auth: &[],
    },
    Agent {
        id: "acp-muse",
        name: "Muse Code",
        command: "muse",
        args: &["acp"],
        login: "muse login",
        icon: "icons/terminal.svg",
        launch: None,
        adapter: false,
        dictation_cleanup: DictationCleanup::Unavailable,
        auth: &[],
    },
    Agent {
        id: "acp-fx",
        name: "fx",
        command: "fx",
        args: &["acp"],
        login: "fx login",
        icon: "icons/terminal.svg",
        launch: None,
        adapter: false,
        dictation_cleanup: DictationCleanup::Unavailable,
        auth: &[],
    },
];

pub(crate) fn by_id(id: &str) -> Option<&'static Agent<'static>> {
    AGENTS.iter().find(|agent| agent.id == id)
}

// Chat dispatch runs on the UI thread; only discovery workers search PATH.
static INSTALLED_PI: Mutex<Option<PathBuf>> = Mutex::new(None);

pub(crate) fn installed_pi() -> Option<PathBuf> {
    INSTALLED_PI.lock().unwrap().clone()
}

pub(crate) fn refresh_installed_pi() {
    let _ = by_id(PI_ID).unwrap().detect();
}

impl Agent<'_> {
    pub(crate) fn detect(&self) -> Option<PathBuf> {
        if Path::new(self.command).is_absolute() {
            return is_executable(Path::new(self.command)).then(|| self.command.into());
        }
        let path = self.detect_in(search_dirs());
        self.remember_pi(path.as_deref());
        path
    }

    fn remember_pi(&self, path: Option<&Path>) {
        if self.id == PI_ID {
            let native = path.filter(|path| self.uses_pi_rpc(path));
            *INSTALLED_PI.lock().unwrap() = native.map(Path::to_owned);
        }
    }

    fn detect_in(&self, dirs: impl IntoIterator<Item = impl AsRef<Path>>) -> Option<PathBuf> {
        let lookup = |dir: &Path, command: &str| {
            executable_in(dir, command)
                .filter(|path| self.launch.is_some() || !crate::acp_instances::cli::is_alias(path))
        };
        let mut fallback = None;
        for dir in dirs {
            let dir = dir.as_ref();
            if let Some(path) = lookup(dir, self.command) {
                return Some(path);
            }
            if self.id == PI_ID && fallback.is_none() {
                fallback = lookup(dir, "pi-acp");
            }
        }
        fallback
    }

    pub(crate) fn uses_pi_rpc(&self, executable: &Path) -> bool {
        self.id == PI_ID && executable.file_stem() == Some(std::ffi::OsStr::new("pi"))
    }

    pub(crate) fn cleanup_mode(&self, executable: &Path) -> DictationCleanup {
        match self.dictation_cleanup {
            DictationCleanup::PiRpc if !self.uses_pi_rpc(executable) => {
                DictationCleanup::Unavailable
            }
            mode => mode,
        }
    }

    pub(crate) fn format_error(&self, error: String) -> String {
        format!("{}: {error}", self.name)
    }
}

type Detected = [Option<PathBuf>; AGENTS.len()];

#[derive(Default)]
pub(crate) enum Discovery {
    #[default]
    Idle,
    Checking(Option<Box<Detected>>),
    Ready(Box<Detected>),
}

impl Discovery {
    pub(crate) fn paths(&self) -> Option<&Detected> {
        match self {
            Self::Ready(paths) => Some(paths),
            Self::Checking(previous) => previous.as_deref(),
            Self::Idle => None,
        }
    }
}

pub(crate) fn discover() -> Detected {
    let paths = discover_in(search_dirs());
    for (agent, path) in AGENTS.iter().zip(&paths) {
        agent.remember_pi(path.as_deref());
    }
    paths
}

pub(crate) fn search_dirs() -> impl Iterator<Item = PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let home = directories::BaseDirs::new();
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .take(256)
        .collect::<Vec<_>>()
        .into_iter()
        .chain(home.into_iter().flat_map(|home| {
            let home = home.home_dir();
            [
                ".local/bin",
                ".opencode/bin",
                ".cargo/bin",
                ".bun/bin",
                ".npm-global/bin",
                ".volta/bin",
                "bin",
            ]
            .map(|dir| home.join(dir))
        }))
}

fn discover_in(dirs: impl IntoIterator<Item = PathBuf>) -> Detected {
    let dirs: Vec<_> = dirs.into_iter().filter(|dir| dir.is_absolute()).collect();
    std::array::from_fn(|index| AGENTS[index].detect_in(&dirs))
}

pub(crate) fn executable_in(dir: &Path, command: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    let candidates = ["exe", "cmd", "bat"].map(|ext| dir.join(command).with_extension(ext));
    #[cfg(not(windows))]
    let candidates = [dir.join(command)];
    candidates.into_iter().find(|path| is_executable(path))
}

pub(crate) fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    metadata.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_agent_clis_in_search_order_but_not_the_antigravity_desktop_app() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let put = |dir: &Path, command: &str, executable: bool| {
            let path = dir.join(command);
            #[cfg(windows)]
            let path = if executable {
                path.with_extension("exe")
            } else {
                path
            };
            std::fs::write(&path, b"").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = if executable { 0o700 } else { 0o600 };
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            }
            path
        };
        let opencode = put(first.path(), "opencode", true);
        put(first.path(), "antigravity", true);
        put(first.path(), "agy", false);
        put(second.path(), "opencode", true);

        for command in ["claude", "codex"] {
            put(first.path(), command, true);
        }
        let dirs = || [first.path().to_owned(), second.path().to_owned()];
        assert_eq!(
            discover_in(dirs()).iter().flatten().collect::<Vec<_>>(),
            [&opencode]
        );
        let agy = put(second.path(), "agy", true);
        let codex = put(first.path(), "codex-acp", true);
        let pi = by_id(PI_ID).unwrap();
        let adapter = put(first.path(), "pi-acp", true);
        assert_eq!(pi.detect_in(dirs()).as_ref(), Some(&adapter));
        assert!(!pi.uses_pi_rpc(&adapter));
        let native = put(second.path(), "pi", true);
        assert_eq!(
            discover_in(dirs()).iter().flatten().collect::<Vec<_>>(),
            [&opencode, &agy, &codex, &native]
        );
        assert!(pi.uses_pi_rpc(&native));
        assert_eq!(pi.cleanup_mode(&adapter), DictationCleanup::Unavailable);
        assert_eq!(pi.cleanup_mode(&native), DictationCleanup::PiRpc);
        assert_eq!(
            by_id(OPENCODE_ID).unwrap().cleanup_mode(&opencode),
            DictationCleanup::OpenCodeAcp,
        );
        assert_eq!(
            by_id("acp-codex").unwrap().cleanup_mode(&codex),
            DictationCleanup::Unavailable,
        );
    }
}

#[derive(Clone, Default)]
pub(crate) enum Maintenance {
    #[default]
    Idle,
    Checking,
    Ready {
        package: String,
        installed: String,
        latest: String,
    },
    Native {
        installed: String,
        latest: Option<String>,
    },
    Updating(String),
    Failed(String),
    Unsupported(String),
}

impl Maintenance {
    pub(crate) fn busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Updating(_))
    }
}

fn npm_command() -> Result<std::process::Command, String> {
    let npm = search_dirs()
        .find_map(|dir| executable_in(&dir, "npm"))
        .ok_or("npm not found")?;
    Ok(std::process::Command::new(npm))
}

fn npm_output(args: &[&str]) -> Result<String, String> {
    let output = npm_command()?
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|err| err.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr)
            .chars()
            .take(500)
            .collect());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn npm_installation(path: &Path) -> Result<(String, String), String> {
    let root = PathBuf::from(npm_output(&["root", "-g"])?)
        .canonicalize()
        .map_err(|err| err.to_string())?;
    let executable = path.canonicalize().map_err(|err| err.to_string())?;
    let relative = executable
        .strip_prefix(&root)
        .map_err(|_| "Not a verified global npm installation".to_owned())?;
    let mut parts = relative.components();
    let first = parts
        .next()
        .ok_or("Missing package")?
        .as_os_str()
        .to_string_lossy();
    let package = if first.starts_with('@') {
        format!(
            "{first}/{}",
            parts
                .next()
                .ok_or("Missing package")?
                .as_os_str()
                .to_string_lossy()
        )
    } else {
        first.into_owned()
    };
    let metadata: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root.join(&package).join("package.json")).map_err(|err| err.to_string())?,
    )
    .map_err(|err| err.to_string())?;
    if metadata["name"].as_str() != Some(package.as_str()) {
        return Err("Package identity mismatch".into());
    }
    // Do not pass an arbitrary package spec or flags to the package manager.
    if !package
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"@/._-".contains(&b))
        || package.starts_with('-')
    {
        return Err("Invalid npm package name".into());
    }
    let version = metadata["version"]
        .as_str()
        .ok_or("Missing installed version")?
        .to_owned();
    Ok((package, version))
}

fn parse_version(version: &str) -> Option<([u64; 3], bool)> {
    let version = version.split('+').next()?;
    let (core, prerelease) = version
        .split_once('-')
        .map_or((version, false), |(core, _)| (core, true));
    let mut parts = core.split('.');
    let numbers = [
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ];
    if parts.next().is_some() {
        return None;
    }
    Some((numbers, !prerelease))
}

pub(crate) fn newer_release(installed: &str, latest: &str) -> bool {
    parse_version(installed)
        .zip(parse_version(latest))
        .is_some_and(|(installed, latest)| latest > installed)
}

fn check_npm_release(package: String, installed: String) -> Maintenance {
    match npm_output(&[
        "view",
        &package,
        "dist-tags.latest",
        "--fetch-retries=0",
        "--fetch-timeout=15000",
    ]) {
        Ok(latest) if !latest.is_empty() => Maintenance::Ready {
            package,
            installed,
            latest,
        },
        Ok(_) => Maintenance::Failed("Registry returned no version".into()),
        Err(err) => Maintenance::Failed(err),
    }
}

pub(crate) fn check_maintenance(agent: &Agent, path: &Path) -> Maintenance {
    if let Ok((package, installed)) = npm_installation(path) {
        return check_npm_release(package, installed);
    }
    let output = smol::block_on(crate::acp_usage::cli_output(
        path,
        &["--version"],
        std::time::Duration::from_secs(5),
    ));
    let Some(installed) = output
        .as_deref()
        .ok()
        .and_then(|bytes| cli_version(&String::from_utf8_lossy(bytes)))
    else {
        return Maintenance::Unsupported("This installation did not report its version.".into());
    };
    let repo = match agent.id {
        OPENCODE_ID => Some("anomalyco/opencode"),
        "acp-antigravity" => Some("google-antigravity/antigravity-cli"),
        PI_ID if agent.uses_pi_rpc(path) => Some("earendil-works/pi"),
        OMP_ID => Some("can1357/oh-my-pi"),
        _ => None,
    };
    let latest = repo.and_then(github_release);
    Maintenance::Native { installed, latest }
}

fn cli_version(output: &str) -> Option<String> {
    output
        .split(|ch: char| ch.is_whitespace() || ch == '/')
        .take(64)
        .map(|word| word.trim_matches([',', '(', ')']).trim_start_matches('v'))
        .find(|word| word.len() <= 64 && parse_version(word).is_some())
        .map(str::to_owned)
}

fn github_release(repo: &str) -> Option<String> {
    use std::io::Read as _;
    let response = reqwest::blocking::Client::builder()
        .user_agent("shob")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .ok()?
        .get(format!(
            "https://api.github.com/repos/{repo}/releases/latest"
        ))
        .send()
        .ok()?
        .error_for_status()
        .ok()?;
    let mut bytes = Vec::new();
    response.take(256 * 1024 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 256 * 1024 {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    cli_version(value["tag_name"].as_str()?)
}

pub(crate) fn update_maintenance(
    path: &Path,
    expected: &str,
    latest: &str,
    progress: impl Fn(String),
) -> Maintenance {
    match npm_installation(path) {
        Ok((package, _)) if package == expected => {}
        _ => return Maintenance::Failed("Installation changed; check again".into()),
    }
    if !latest
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
        || latest.is_empty()
    {
        return Maintenance::Failed("Invalid registry version".into());
    }
    let install = || -> Result<(), String> {
        use std::io::Read;
        use std::process::Stdio;
        let mut child = npm_command()?
            .args([
                "install",
                "-g",
                &format!("{expected}@{latest}"),
                "--no-audit",
                "--no-fund",
                "--loglevel=notice",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| err.to_string())?;
        let mut output = child.stderr.take().ok_or("No installer output")?;
        let mut chunk = [0u8; 1024];
        let mut last = String::new();
        while let Ok(count) = output.read(&mut chunk) {
            if count == 0 {
                break;
            }
            let message = String::from_utf8_lossy(&chunk[..count]);
            if let Some(line) = message.lines().rev().find(|line| !line.trim().is_empty()) {
                last = line
                    .chars()
                    .filter(|ch| !ch.is_control())
                    .take(300)
                    .collect();
                progress(last.clone());
            }
        }
        let status = child.wait().map_err(|err| err.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("Installer exited with {status}: {last}"))
        }
    };
    match install() {
        Ok(()) => {
            progress("Verifying installed version…".into());
            match npm_installation(path) {
            Ok((package, installed)) if installed == latest => check_npm_release(package, installed),
            _ => Maintenance::Failed("Installer finished but the detected version did not match. Rescan and check again.".into()),
            }
        }
        Err(err) => Maintenance::Failed(err),
    }
}

pub(crate) fn find_command(command: &str) -> Option<PathBuf> {
    search_dirs().find_map(|dir| executable_in(&dir, command))
}

#[cfg(test)]
#[test]
fn maintenance_never_downgrades_or_guesses_versions() {
    assert!(newer_release("1.9.0", "1.10.0"));
    assert!(newer_release("2.0.0-beta", "2.0.0"));
    assert!(!newer_release("2.0.0", "1.9.9"));
    assert!(!newer_release("unknown", "2.0.0"));
    for (output, expected) in [
        ("opencode v2.4.5\n", Some("2.4.5")),
        ("omp/19.4.9\n", Some("19.4.9")),
        ("1.5.26\n", Some("1.5.26")),
        ("unknown", None),
    ] {
        assert_eq!(cli_version(output).as_deref(), expected);
    }
    assert!(!newer_release("2.0.0", "2.0.0"));
}
