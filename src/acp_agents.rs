use std::path::{Path, PathBuf};

pub(crate) const PI_ID: &str = "acp-pi";
pub(crate) const OMP_ID: &str = "acp-omp";
pub(crate) const OPENCODE_ID: &str = "acp-opencode";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DictationCleanup {
    Unavailable,
    PiRpc,
    OmpRpc,
    OpenCodeAcp,
}

pub(crate) struct Agent {
    pub(crate) id: &'static str,
    pub(crate) name: &'static str,
    pub(crate) command: &'static str,
    pub(crate) args: &'static [&'static str],
    pub(crate) login: &'static str,
    pub(crate) icon: &'static str,
    pub(crate) adapter: bool,
    pub(crate) dictation_cleanup: DictationCleanup,
    pub(crate) auth: &'static [(&'static str, &'static [&'static str])],
}

pub(crate) static AGENTS: [Agent; 10] = [
    Agent {
        id: OPENCODE_ID,
        name: "OpenCode",
        command: "opencode",
        args: &["acp"],
        login: "opencode auth login",
        icon: "icons/acp/opencode.svg",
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
        adapter: false,
        dictation_cleanup: DictationCleanup::OmpRpc,
        auth: &[("agent", &[])],
    },
];

pub(crate) fn by_id(id: &str) -> Option<&'static Agent> {
    AGENTS.iter().find(|agent| agent.id == id)
}

impl Agent {
    pub(crate) fn detect(&self) -> Option<PathBuf> {
        self.detect_in(search_dirs())
    }

    fn detect_in(&self, dirs: impl IntoIterator<Item = impl AsRef<Path>>) -> Option<PathBuf> {
        let mut fallback = None;
        for dir in dirs {
            let dir = dir.as_ref();
            if let Some(path) = executable_in(dir, self.command) {
                return Some(path);
            }
            if self.id == PI_ID && fallback.is_none() {
                fallback = executable_in(dir, "pi-acp");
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
    discover_in(search_dirs())
}

fn search_dirs() -> impl Iterator<Item = PathBuf> {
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

fn executable_in(dir: &Path, command: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    let candidates = ["exe", "cmd", "bat"].map(|ext| dir.join(command).with_extension(ext));
    #[cfg(not(windows))]
    let candidates = [dir.join(command)];
    candidates.into_iter().find(|path| is_executable(path))
}

fn is_executable(path: &Path) -> bool {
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

pub(crate) fn newer_release(installed: &str, latest: &str) -> bool {
    fn parse(version: &str) -> Option<([u64; 3], bool)> {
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
    parse(installed)
        .zip(parse(latest))
        .is_some_and(|(installed, latest)| latest > installed)
}

pub(crate) fn check_maintenance(path: &Path) -> Maintenance {
    let (package, installed) = match npm_installation(path) {
        Ok(value) => value,
        Err(err) => return Maintenance::Unsupported(err),
    };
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
            Ok((_, installed)) if installed == latest => check_maintenance(path),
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
    assert!(!newer_release("2.0.0", "2.0.0"));
}
