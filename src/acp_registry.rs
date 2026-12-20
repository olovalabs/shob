use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::acp_instances::Launch;

const INDEX: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
const MAX_INDEX: u64 = 4 * 1024 * 1024;
const MAX_DOWNLOAD: u64 = 512 * 1024 * 1024;
const MAX_EXTRACTED: u64 = 2 * 1024 * 1024 * 1024;
const MAX_FILES: usize = 32_768;

#[derive(Deserialize)]
struct Index {
    version: String,
    agents: Vec<Entry>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Entry {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    #[serde(default)]
    pub(crate) description: String,
    pub(crate) icon: Option<String>,
    #[serde(skip)]
    pub(crate) compatible: bool,
    distribution: Distribution,
}

#[derive(Clone, Debug, Deserialize)]
struct Distribution {
    #[serde(default)]
    binary: BTreeMap<String, Binary>,
    npx: Option<Package>,
    uvx: Option<Package>,
}

#[derive(Clone, Debug, Deserialize)]
struct Binary {
    archive: String,
    sha256: Option<String>,
    cmd: String,
    #[serde(flatten)]
    options: Options,
}

#[derive(Clone, Debug, Deserialize)]
struct Package {
    package: String,
    #[serde(flatten)]
    options: Options,
}

#[derive(Clone, Debug, Deserialize)]
struct Options {
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

fn platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    let libc = if cfg!(all(target_os = "linux", target_env = "musl")) {
        "-musl"
    } else {
        ""
    };
    format!("{os}-{}{libc}", std::env::consts::ARCH)
}

fn get(url: &str, seconds: u64) -> Result<reqwest::blocking::Response> {
    let response = reqwest::blocking::Client::builder()
        .https_only(true)
        .user_agent(concat!("Shob/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(seconds))
        .build()?
        .get(url)
        .send()?
        .error_for_status()?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "Unexpected HTTP status: {}",
        response.status()
    );
    Ok(response)
}

pub(crate) fn fetch() -> Result<Vec<Entry>, String> {
    let mut entries = fetch_index().map_err(|err| format!("ACP Registry: {err:#}"))?;
    if crate::acp_instances::list()
        .iter()
        .any(|item| item.registry_id.as_deref() == Some("fx"))
        && !entries.iter().any(|entry| entry.id == "fx")
        && let Ok(entry) = fx_release()
    {
        entries.push(entry);
    }
    Ok(entries)
}

pub(crate) const FX_SUPPORTED: bool = cfg!(all(
    any(target_os = "linux", target_os = "macos"),
    any(target_arch = "x86_64", target_arch = "aarch64")
));

pub(crate) fn fx_release() -> Result<Entry, String> {
    let mut tag = String::new();
    get("https://releases.fx.sh/latest.txt", 10)
        .and_then(|response| {
            response.take(128).read_to_string(&mut tag)?;
            fx_entry(tag.trim(), &platform())
        })
        .map_err(|err| format!("Could not check fx releases: {err:#}"))
}

fn fx_entry(tag: &str, target: &str) -> Result<Entry> {
    let version = tag.strip_prefix('v').context("Invalid fx release tag")?;
    let mut parts = version.split('.');
    ensure!(
        (0..3).all(|_| parts.next().is_some_and(|part| {
            !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())
        })) && parts.next().is_none(),
        "Invalid fx release version"
    );
    let archive_target = match target {
        "linux-x86_64" | "linux-x86_64-musl" => "linux-x86_64",
        "linux-aarch64" | "linux-aarch64-musl" => "linux-aarch64",
        "darwin-x86_64" => "macos-x86_64",
        "darwin-aarch64" => "macos-aarch64",
        _ => bail!("fx requires Linux or macOS on x86_64 or ARM64"),
    };
    let binary = Binary {
        archive: format!("https://releases.fx.sh/{tag}/fx-{archive_target}.tar.gz"),
        sha256: None,
        cmd: "fx".into(),
        options: Options {
            args: vec!["acp".into()],
            // Shob manages the pinned version recorded for this installation.
            env: [("FX_AUTO_UPGRADE".into(), "0".into())].into(),
        },
    };
    Ok(Entry {
        id: "fx".into(),
        name: "fx".into(),
        version: version.into(),
        description: "Vercel coding agent".into(),
        icon: None,
        compatible: true,
        distribution: Distribution {
            binary: [(target.to_owned(), binary)].into(),
            npx: None,
            uvx: None,
        },
    })
}

fn fetch_index() -> Result<Vec<Entry>> {
    let mut bytes = Vec::new();
    get(INDEX, 30)?
        .take(MAX_INDEX + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_INDEX, "Registry too large");
    parse_index(&bytes, &platform())
}

fn parse_index(bytes: &[u8], target: &str) -> Result<Vec<Entry>> {
    let mut index: Index = serde_json::from_slice(bytes)?;
    ensure!(
        index.version.starts_with("1."),
        "Unsupported registry version"
    );
    for entry in &mut index.agents {
        let dist = &mut entry.distribution;
        dist.binary.retain(|key, _| key == target);
        entry.compatible = !dist.binary.is_empty() || dist.npx.is_some() || dist.uvx.is_some();
        entry.icon = entry
            .icon
            .take()
            .filter(|icon| icon.starts_with("https://"));
    }
    Ok(index.agents)
}

pub(crate) fn install(entry: &Entry, mut progress: impl FnMut(String)) -> Result<Launch, String> {
    progress("Preparing 0%".into());
    install_entry(entry, &mut progress).map_err(|err| format!("{}: {err:#}", entry.name))
}

fn install_entry(entry: &Entry, progress: &mut dyn FnMut(String)) -> Result<Launch> {
    ensure!(
        valid_name(&entry.id) && valid_name(&entry.version),
        "Invalid agent ID or version"
    );
    let tools = std::path::absolute(crate::paths::data_dir())?.join("acp-tools");
    fs::create_dir_all(&tools)?;
    // uv embeds absolute paths in launchers. Publish this directory only after installation succeeds.
    let stage = tempfile::Builder::new()
        .prefix(&format!("{}-{}-", entry.id, entry.version))
        .tempdir_in(tools)?;
    let root = stage.path();
    let dist = &entry.distribution;
    let (command, options) = if let Some(binary) = dist.binary.values().next() {
        (install_binary(root, binary, progress)?, &binary.options)
    } else if let Some(npx) = &dist.npx {
        (
            install_package(root, npx, &entry.version, false, progress)?,
            &npx.options,
        )
    } else if let Some(uvx) = &dist.uvx {
        (
            install_package(root, uvx, &entry.version, true, progress)?,
            &uvx.options,
        )
    } else {
        bail!("No distribution for {}", platform());
    };
    ensure!(
        command.is_file() && command.canonicalize()?.starts_with(root.canonicalize()?),
        "Invalid installed command"
    );
    let command = command
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("Non-UTF-8 install path"))?;
    let _ = stage.keep();
    Ok(Launch {
        command,
        args: options.args.clone(),
        env: options.env.clone(),
    })
}

fn valid_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        && !name.ends_with('.')
}

fn package_name<'a>(spec: &'a str, version: &str, python: bool) -> Result<&'a str> {
    let name = spec
        .strip_suffix(version)
        .and_then(|s| s.strip_suffix('@').or_else(|| s.strip_suffix("==")))
        .unwrap_or(spec);
    let valid_scope = !python
        && name
            .strip_prefix('@')
            .and_then(|s| s.split_once('/'))
            .is_some_and(|(scope, package)| valid_name(scope) && valid_name(package));
    ensure!(
        valid_name(name) || valid_scope,
        "Invalid or mismatched registry package: {spec}"
    );
    Ok(name)
}

fn install_package(
    root: &Path,
    package: &Package,
    version: &str,
    python: bool,
    progress: &mut dyn FnMut(String),
) -> Result<PathBuf> {
    let name = package_name(&package.package, version, python)?;
    let tool = if python { "uv" } else { "npm" };
    let path = crate::acp_agents::find_command(tool)
        .with_context(|| format!("Install {tool} to use this agent"))?;
    let mut command = Command::new(path);
    command
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    let bin = if python {
        let bin = root.join("bin");
        command
            .env("UV_TOOL_DIR", root.join("tools"))
            .env("UV_TOOL_BIN_DIR", &bin)
            .args(["tool", "install", "--no-config", "--no-progress"])
            .arg(format!("{name}=={version}"));
        bin
    } else {
        fs::write(root.join("package.json"), br#"{"private":true}"#)?;
        command
            .args([
                "install",
                "--no-global",
                "--prefix",
                ".",
                "--no-audit",
                "--no-fund",
                "--no-save",
            ])
            .arg(format!("{name}@{version}"));
        root.join("node_modules/.bin")
    };
    // npm and uv expose no byte total. Count preparation, installation and verification.
    progress("Installing 33%".into());
    let status = command
        .status()
        .with_context(|| format!("Starting {tool}"))?;
    ensure!(status.success(), "{tool} install failed ({status})");
    progress("Verifying 66%".into());
    let executable = if python {
        name.to_owned()
    } else {
        let manifest = File::open(root.join("node_modules").join(name).join("package.json"))?;
        let manifest: serde_json::Value =
            serde_json::from_reader(BufReader::new(manifest.take(MAX_INDEX)))?;
        npm_bin(name, &manifest["bin"])?.to_owned()
    };
    crate::acp_agents::executable_in(&bin, &executable)
        .with_context(|| format!("Missing executable: {executable}"))
}

fn npm_bin<'a>(name: &'a str, bin: &'a serde_json::Value) -> Result<&'a str> {
    let short = name.rsplit('/').next().unwrap_or(name);
    if bin.is_string() || bin.get(short).is_some() {
        return Ok(short);
    }
    let commands = bin.as_object().context("Missing npm bin metadata")?;
    let (first, target) = commands.iter().next().context("Missing npm executable")?;
    ensure!(
        valid_name(first) && commands.values().all(|v| v == target),
        "Ambiguous npm executable"
    );
    Ok(first)
}

fn install_binary(
    root: &Path,
    binary: &Binary,
    progress: &mut dyn FnMut(String),
) -> Result<PathBuf> {
    let command = root.join(relative(&binary.cmd)?);
    let mut archive = tempfile::tempfile_in(root)?;
    progress("Fetching".into());
    let response = get(&binary.archive, 300)?;
    let length = response.content_length();
    download(
        response,
        &mut archive,
        binary.sha256.as_deref(),
        length,
        progress,
    )?;
    archive.rewind()?;
    let path = url::Url::parse(&binary.archive)?
        .path()
        .to_ascii_lowercase();
    progress("Unpacking".into());
    let mut output = Extraction::new(root);
    if path.ends_with(".zip") {
        output.zip(archive)?;
    } else if path.ends_with(".tar.gz") || path.ends_with(".tgz") {
        output.tar(flate2::read::GzDecoder::new(archive))?;
    } else if path.ends_with(".tar.bz2") || path.ends_with(".tbz2") {
        output.tar(bzip2::read::BzDecoder::new(archive))?;
    } else {
        let size = archive.metadata()?.len();
        output.file(&command, archive, size, true)?;
    }
    output.finish()?;
    progress("Checking command".into());
    #[cfg(windows)]
    let command = if !command.is_file() && command.extension().is_none() {
        command.with_extension("exe")
    } else {
        command
    };
    ensure!(command.is_file(), "Missing executable: {}", binary.cmd);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&command, fs::Permissions::from_mode(0o755))?;
    }
    Ok(command)
}

fn download(
    mut source: impl Read,
    mut out: impl Write,
    expected: Option<&str>,
    length: Option<u64>,
    progress: &mut dyn FnMut(String),
) -> Result<()> {
    ensure!(length.unwrap_or(0) <= MAX_DOWNLOAD, "Download too large");
    ensure!(length != Some(0), "Empty agent download");
    progress(if length.is_some() {
        "Downloading 0%".into()
    } else {
        "Downloading".into()
    });
    let mut reported = 0;
    let mut digest = Sha256::new();
    let mut total = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = source.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        total += count as u64;
        ensure!(total <= MAX_DOWNLOAD, "Download too large");
        if expected.is_some() {
            digest.update(&buffer[..count]);
        }
        out.write_all(&buffer[..count])?;
        if let Some(length) = length {
            let percent = total * 100 / length;
            if percent > reported && percent < 100 {
                reported = percent;
                progress(format!("Downloading {percent}%"));
            }
        } else {
            let mib = total / (1024 * 1024);
            if mib >= reported + 8 {
                reported = mib;
                progress(format!("Downloading {mib} MiB"));
            }
        }
    }
    ensure!(total > 0, "Empty agent download");
    ensure!(length.is_none_or(|n| n == total), "Download size mismatch");
    if let Some(expected) = expected {
        progress("Verifying".into());
        ensure!(
            format!("{:x}", digest.finalize()).eq_ignore_ascii_case(expected),
            "Agent SHA-256 mismatch"
        );
    }
    Ok(())
}

fn relative(name: &str) -> Result<PathBuf> {
    ensure!(
        !name.contains([':', '\0']) && !name.starts_with(['/', '\\']),
        "Unsafe archive path: {name}"
    );
    let mut path = PathBuf::new();
    for part in name.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        ensure!(!part.ends_with(['.', ' ']), "Unsafe archive path: {name}");
        #[cfg(windows)]
        {
            let stem = part.split('.').next().unwrap_or_default().trim_end();
            let upper = stem.to_ascii_uppercase();
            ensure!(
                !matches!(
                    upper.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                ) && !["COM", "LPT"].into_iter().any(|prefix| {
                    upper.strip_prefix(prefix).is_some_and(|number| {
                        number.len() == 1 && number.as_bytes()[0].is_ascii_digit()
                            || matches!(number, "¹" | "²" | "³")
                    })
                }),
                "Reserved device name: {name}"
            );
        }
        path.push(part);
    }
    Ok(path)
}

struct Extraction<'a> {
    root: &'a Path,
    remaining: u64,
    links: Vec<(PathBuf, PathBuf)>,
}

impl<'a> Extraction<'a> {
    fn new(root: &'a Path) -> Self {
        Self {
            root,
            remaining: MAX_EXTRACTED,
            links: Vec::new(),
        }
    }

    fn file(&mut self, path: &Path, source: impl Read, size: u64, executable: bool) -> Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(size)
            .context("Agent archive too large")?;
        fs::create_dir_all(path.parent().context("Missing parent directory")?)?;
        let mut file = File::create_new(path)?;
        ensure!(
            io::copy(&mut source.take(size + 1), &mut file)? == size,
            "Incorrect archive file size"
        );
        if executable {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o755))?;
            }
        }
        Ok(())
    }

    fn tar(&mut self, source: impl Read) -> Result<()> {
        let mut archive = tar::Archive::new(source.take(MAX_EXTRACTED));
        for (index, entry) in archive.entries()?.enumerate() {
            ensure!(index < MAX_FILES, "Too many archive files");
            let entry = entry?;
            let path = self.root.join(relative(
                entry.path()?.to_str().context("Invalid tar path")?,
            )?);
            let kind = entry.header().entry_type();
            if kind.is_dir() {
                fs::create_dir_all(path)?;
            } else if kind.is_file() {
                let size = entry.size();
                let executable = entry.header().mode()? & 0o111 != 0;
                self.file(&path, entry, size, executable)?;
            } else if kind.is_symlink() || kind.is_hard_link() {
                let target = entry.link_name()?.context("Missing link target")?;
                ensure!(
                    target.as_os_str().len() <= 4096,
                    "Invalid archive link size"
                );
                if kind.is_hard_link() {
                    let name = target.to_str().context("Invalid hard link target")?;
                    let source = self.root.join(relative(name)?);
                    ensure!(source.is_file(), "Missing hard link target");
                    fs::create_dir_all(path.parent().context("Missing link parent")?)?;
                    fs::hard_link(source, path)?;
                } else {
                    self.links.push((path, target.into_owned()));
                }
            } else if !kind.is_pax_global_extensions() {
                bail!("Unsupported tar entry");
            }
        }
        // Tar ends before the compressor trailer; read it to verify the stream checksum.
        let mut source = archive.into_inner();
        io::copy(&mut source, &mut io::sink())?;
        ensure!(source.limit() != 0, "Agent archive too large");
        Ok(())
    }

    fn zip(&mut self, source: File) -> Result<()> {
        let mut zip = zip::ZipArchive::new(BufReader::new(source))?;
        ensure!(zip.len() <= MAX_FILES, "Too many archive files");
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            let path = self.root.join(relative(entry.name())?);
            let mode = entry.unix_mode().unwrap_or_default();
            let size = entry.size();
            match mode & 0o170000 {
                0o040000 => fs::create_dir_all(path)?,
                0 if entry.is_dir() => fs::create_dir_all(path)?,
                0 | 0o100000 => self.file(&path, entry, size, mode & 0o111 != 0)?,
                0o120000 => {
                    ensure!((1..=4096).contains(&size), "Invalid archive link size");
                    let mut target = String::new();
                    entry.by_ref().take(size + 1).read_to_string(&mut target)?;
                    ensure!(target.len() as u64 == size, "Invalid archive link size");
                    self.links.push((path, PathBuf::from(target)));
                }
                _ => bail!("Unsupported zip entry"),
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<()> {
        if self.links.is_empty() {
            return Ok(());
        }
        #[cfg(not(unix))]
        bail!("Unsupported archive links");
        #[cfg(unix)]
        {
            // Bundled runtimes may need links. Never extract through one, even indirectly.
            let root = self.root.canonicalize()?;
            for (path, target) in &self.links {
                ensure!(target.is_relative(), "Absolute archive link");
                fs::create_dir_all(path.parent().context("Missing link parent")?)?;
            }
            for (path, target) in &self.links {
                std::os::unix::fs::symlink(target, path)?;
            }
            for (path, _) in self.links {
                ensure!(
                    path.canonicalize()?.starts_with(&root),
                    "Archive link escapes installation"
                );
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fx_releases_use_vendor_platforms_and_stable_versions() -> Result<()> {
        for (target, archive) in [
            ("linux-x86_64", "linux-x86_64"),
            ("linux-aarch64", "linux-aarch64"),
            ("darwin-x86_64", "macos-x86_64"),
            ("darwin-aarch64", "macos-aarch64"),
        ] {
            let entry = fx_entry("v0.0.21", target)?;
            let binary = &entry.distribution.binary[target];
            assert_eq!(
                binary.archive,
                format!("https://releases.fx.sh/v0.0.21/fx-{archive}.tar.gz")
            );
            assert_eq!(binary.options.args, ["acp"]);
            assert!(crate::acp_agents::newer_release("0.0.20", &entry.version));
        }
        assert!(fx_entry("v0.0.21", "windows-x86_64").is_err());
        assert!(fx_entry("v0.0.21/other", "linux-x86_64").is_err());
        Ok(())
    }

    #[test]
    fn selects_host_binary_without_falling_back_to_glibc_on_musl() -> Result<()> {
        let index = br#"{"version":"1.0.0","agents":[
            {"id":"muse-code","name":"Muse Code","version":"1.5.1","distribution":{"binary":{"linux-x86_64":{
                "archive":"https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.5.1-R11278.1&file=muse-x86-linux",
                "sha256":"2b1058e2aff3ed9e5d80c07a9e293ba90f27409efae0b1d9dff728c32197fbec",
                "cmd":"./muse","args":["acp"],"env":{"MUSE_EXPERIMENTAL_ACP":"on"}
            }}}},
            {"id":"claude-acp","name":"Claude","version":"0.118.1","distribution":{"npx":{"package":"@agentclientprotocol/claude-agent-acp@0.118.1"}}}
        ]}"#;
        let entries = parse_index(index, "linux-x86_64")?;
        let binary = &entries[0].distribution.binary["linux-x86_64"];
        assert_eq!(binary.options.env["MUSE_EXPERIMENTAL_ACP"], "on");
        assert_eq!(binary.options.args, ["acp"]);
        let musl = parse_index(index, "linux-x86_64-musl")?;
        assert!(!musl[0].compatible);
        assert!(musl[1].compatible);
        Ok(())
    }

    #[test]
    fn resolves_pinned_packages_and_npm_aliases() -> Result<()> {
        assert_eq!(
            package_name("@google/gemini-cli@0.74.1", "0.74.1", false)?,
            "@google/gemini-cli"
        );
        assert_eq!(
            package_name("minion-code@0.1.44", "0.1.44", true)?,
            "minion-code"
        );
        assert_eq!(
            package_name("fast-agent-acp==0.10.66", "0.10.66", true)?,
            "fast-agent-acp"
        );
        for spec in [
            "--global",
            "../package",
            "@scope/..",
            "agent@1.2.3",
            "https://evil.invalid/a",
        ] {
            assert!(package_name(spec, "1.2.4", false).is_err());
        }
        let bin = serde_json::json!({"gemini":"bundle/gemini.js"});
        assert_eq!(npm_bin("@google/gemini-cli", &bin)?, "gemini");
        Ok(())
    }

    #[test]
    fn reports_download_bytes_without_claiming_install_success() -> Result<()> {
        let mut updates = Vec::new();
        let source = (&b"a"[..]).chain(&b"bcd"[..]);
        download(source, io::sink(), None, Some(4), &mut |s| updates.push(s))?;
        assert_eq!(updates, ["Downloading 0%", "Downloading 25%"]);

        updates.clear();
        let truncated = download(&b"abc"[..], io::sink(), None, Some(4), &mut |s| {
            updates.push(s)
        });
        assert!(truncated.is_err());
        assert_eq!(updates, ["Downloading 0%", "Downloading 75%"]);
        Ok(())
    }

    #[test]
    fn rejects_bad_digests_and_unsafe_archive_paths() -> Result<()> {
        let mut updates = Vec::new();
        let bad = download(&b"abc"[..], io::sink(), Some("bad"), None, &mut |s| {
            updates.push(s)
        });
        assert!(bad.is_err());
        assert_eq!(updates, ["Downloading", "Verifying"]);
        download(
            &b"abc"[..],
            io::sink(),
            Some("BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"),
            Some(3),
            &mut |_| {},
        )?;
        for path in [
            "../other",
            "./a/../../b",
            "C:\\other",
            "/bin",
            "..\\evil",
            "file:stream",
        ] {
            assert!(relative(path).is_err());
        }
        assert_eq!(
            relative("./goose-package\\goose.exe")?,
            Path::new("goose-package/goose.exe")
        );
        Ok(())
    }

    #[test]
    fn extracts_nested_commands_and_rejects_escaping_links() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(3);
        header.set_mode(0o755);
        tar.append_data(&mut header, "./kirocli/bin/kiro-cli", &b"abc"[..])?;
        let mut output = Extraction::new(root.path());
        output.tar(&tar.into_inner()?[..])?;
        assert_eq!(fs::read(root.path().join("kirocli/bin/kiro-cli"))?, b"abc");
        output.links.push((root.path().join("escape"), "..".into()));
        assert!(output.finish().is_err());
        Ok(())
    }
}
