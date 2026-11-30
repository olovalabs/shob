use anyhow::{Context as _, Result, bail, ensure};
use harness::frontmatter::parse_frontmatter;
use harness::skills::{format_skill_invocation, format_skills_for_system_prompt};
use harness::types::Skill;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const CREATOR: &str = "skill-creator";
const BUILT_INS: &[(&str, &str)] = &[
    (
        CREATOR,
        include_str!("../assets/skills/skill-creator/SKILL.md"),
    ),
    (
        "code-review",
        include_str!("../assets/skills/code-review/SKILL.md"),
    ),
    (
        "documentation",
        include_str!("../assets/skills/documentation/SKILL.md"),
    ),
];
const MAX_SKILL_BYTES: u64 = 64 * 1024;
const MAX_PACKAGE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_PACKAGE_ENTRIES: usize = 512;
const MAX_CATALOG_ENTRIES: usize = 128;

#[derive(Default, PartialEq)]
pub struct Catalog {
    pub installed: Vec<Skill>,
    pub system: Vec<Skill>,
    /// Names loaded from shared dirs (e.g. `~/.agents/skills`). The UI treats
    /// these as read-only: they live outside Shob's skills folder, so Shob
    /// can't uninstall them.
    pub shared: HashSet<String>,
    pub skipped: usize,
    pub limited: bool,
    listing: Option<Arc<str>>,
}

/// The shared cross-tool skills dir (`~/.agents/skills`) — also the target of
/// `shob skill setup --agent shared`. `None` when the home dir is unknown.
pub fn common_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|b| b.home_dir().join(".agents").join("skills"))
}

impl Catalog {
    pub fn scan(root: &Path) -> Result<Self> {
        let root = std::path::absolute(root)?;
        let mut catalog = Self::default();
        for &(name, source) in BUILT_INS {
            let path = root.join(name).join("SKILL.md");
            catalog.system.push(parse(source, Some(name), &path)?);
        }
        match fs::symlink_metadata(&root) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(catalog),
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
            _ => bail!("The skills folder is not a readable directory."),
        }
        for (index, entry) in fs::read_dir(root)?.enumerate() {
            if index == MAX_CATALOG_ENTRIES {
                catalog.limited = true;
                break;
            }
            let entry = entry?;
            let Some(name) = entry
                .file_name()
                .into_string()
                .ok()
                .filter(|name| valid_name(name))
            else {
                continue;
            };
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let path = entry.path().join("SKILL.md");
            match read_skill(&path).and_then(|source| parse(&source, Some(&name), &path)) {
                Ok(skill) => catalog.installed.push(skill),
                Err(_) => catalog.skipped += 1,
            }
        }
        catalog.finish();
        Ok(catalog)
    }

    /// Scan `root` plus the shared [`common_dir`]. `root` wins name
    /// collisions; shared-only skills land in `installed` (so completions,
    /// expansion, and the system-prompt listing all see them) and are
    /// recorded in `shared`.
    pub fn scan_with_common(root: &Path) -> Result<Self> {
        let extra: Vec<PathBuf> = common_dir().into_iter().collect();
        Self::scan_merged(root, &extra)
    }

    /// Scan `root` plus `extra` shared dirs. Split from [`Self::scan`] so
    /// tests can pass temp dirs instead of touching the real home dir.
    pub fn scan_merged(root: &Path, extra: &[PathBuf]) -> Result<Self> {
        let mut catalog = Self::scan(root)?;
        let mut seen: HashSet<String> =
            catalog.installed.iter().map(|s| s.name.clone()).collect();
        for dir in extra {
            let Ok(dir) = std::path::absolute(dir) else {
                continue;
            };
            // Missing/unreadable shared dirs are skipped silently — a plain
            // checkout has no `.agents/` folder. Symlinks are allowed here:
            // the shared dir is commonly dotfiles-managed.
            if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
                continue;
            }
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries {
                if catalog.installed.len() >= MAX_CATALOG_ENTRIES {
                    catalog.limited = true;
                    break;
                }
                let Ok(entry) = entry else {
                    catalog.skipped += 1;
                    continue;
                };
                let Some(name) = entry
                    .file_name()
                    .into_string()
                    .ok()
                    .filter(|name| valid_name(name))
                else {
                    continue;
                };
                if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    continue;
                }
                let path = entry.path().join("SKILL.md");
                match read_skill(&path).and_then(|source| parse(&source, Some(&name), &path)) {
                    // First registration wins: a `root` skill (or an earlier
                    // shared dir) keeps the name; the loser drops silently.
                    Ok(skill) if seen.insert(skill.name.clone()) => {
                        catalog.shared.insert(skill.name.clone());
                        catalog.installed.push(skill);
                    }
                    Ok(_) => {}
                    Err(_) => catalog.skipped += 1,
                }
            }
            if catalog.limited {
                break;
            }
        }
        catalog.finish();
        Ok(catalog)
    }

    fn finish(&mut self) {
        self.installed
            .sort_unstable_by(|a, b| a.name.cmp(&b.name));
        let listing = format_skills_for_system_prompt(&self.installed);
        self.listing = (!listing.is_empty()).then(|| Arc::from(listing));
    }

    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.installed
            .binary_search_by(|skill| skill.name.as_str().cmp(name))
            .ok()
            .map(|index| &self.installed[index])
    }

    pub fn system_suffix(&self, base: Option<Arc<str>>) -> Option<Arc<str>> {
        match (base, &self.listing) {
            (Some(base), Some(listing)) => Some(Arc::from(format!("{base}\n\n{listing}"))),
            (base, listing) => base.or_else(|| listing.clone()),
        }
    }

    pub fn expand(&self, prompt: &str) -> Option<String> {
        let (name, args) = invocation(prompt)?;
        let skill = self.get(name)?;
        Some(format_skill_invocation(skill, Some(args)))
    }
}

fn invocation(prompt: &str) -> Option<(&str, &str)> {
    let command = prompt.trim_start().strip_prefix("/skill:")?;
    let end = command.find(char::is_whitespace).unwrap_or(command.len());
    let (name, args) = command.split_at(end);
    valid_name(name).then_some((name, args.trim()))
}

pub fn mention(prompt: &str) -> bool {
    invocation(prompt).is_some()
}

pub fn title(name: &str) -> String {
    name.split('-')
        .filter_map(|part| {
            let mut chars = part.chars();
            Some(format!(
                "{}{}",
                chars.next()?.to_ascii_uppercase(),
                chars.as_str()
            ))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

fn parse(source: &str, folder: Option<&str>, path: &Path) -> Result<Skill> {
    let (metadata, body) = parse_frontmatter(source.trim_start_matches('\u{feff}'))
        .map_err(anyhow::Error::msg)
        .context("Invalid SKILL.md frontmatter")?;
    let name = metadata["name"].as_str().context("SKILL.md needs a name")?;
    ensure!(
        valid_name(name),
        "Use a lowercase, hyphenated skill name (up to 64 characters)."
    );
    ensure!(
        folder.is_none_or(|folder| folder == name),
        "The skill name must match its folder name."
    );
    let description = metadata["description"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.chars().count() <= 1024)
        .context("SKILL.md needs a description of 1–1024 characters")?;
    ensure!(
        !body.trim().is_empty(),
        "SKILL.md needs instructions below the frontmatter."
    );
    Ok(Skill {
        name: name.into(),
        description: description.into(),
        content: body,
        file_path: path.to_string_lossy().into_owned(),
        disable_model_invocation: metadata["disable-model-invocation"].as_bool(),
    })
}

fn read_skill(path: &Path) -> Result<String> {
    ensure!(
        fs::symlink_metadata(path)?.file_type().is_file(),
        "SKILL.md must be a regular file."
    );
    let mut source = String::new();
    File::open(path)?
        .take(MAX_SKILL_BYTES + 1)
        .read_to_string(&mut source)?;
    ensure!(
        source.len() as u64 <= MAX_SKILL_BYTES,
        "SKILL.md is larger than 64 KiB."
    );
    Ok(source)
}

pub fn ensure_root(root: &Path) -> Result<()> {
    fs::create_dir_all(root)?;
    ensure!(
        !fs::symlink_metadata(root)?.file_type().is_symlink(),
        "The skills folder cannot be a symbolic link."
    );
    Ok(())
}

pub enum Change {
    InstallSystem(String),
    Import(PathBuf),
    Uninstall(String),
}

impl Change {
    pub fn apply(self, root: &Path) -> Result<()> {
        ensure_root(root)?;
        match self {
            Self::InstallSystem(name) => {
                let (_, source) = BUILT_INS
                    .iter()
                    .find(|(id, _)| *id == name)
                    .context("Unknown system skill")?;
                publish(root, &name, |package| {
                    fs::write(package.join("SKILL.md"), source)?;
                    Ok(())
                })
            }
            Self::Import(path) => {
                ensure!(
                    fs::symlink_metadata(&path)?.is_dir(),
                    "Choose a regular skill folder."
                );
                let manifest = path.join("SKILL.md");
                let source = read_skill(&manifest).context("Could not read SKILL.md")?;
                let skill = parse(&source, None, &manifest)?;
                ensure!(
                    !root.canonicalize()?.starts_with(path.canonicalize()?),
                    "Choose a folder outside the skills destination."
                );
                publish(root, &skill.name, |package| {
                    let mut entries = MAX_PACKAGE_ENTRIES;
                    let mut bytes = MAX_PACKAGE_BYTES;
                    copy_package(&path, package, 0, &mut entries, &mut bytes)?;
                    let copied = package.join("SKILL.md");
                    parse(&read_skill(&copied)?, Some(&skill.name), &copied)?;
                    Ok(())
                })
            }
            Self::Uninstall(name) => {
                ensure!(valid_name(&name), "Invalid skill name.");
                let path = root.join(&name);
                ensure!(
                    fs::symlink_metadata(&path)?.is_dir(),
                    "The skill is no longer installed."
                );
                let staging = tempfile::Builder::new()
                    .prefix(".remove-")
                    .tempdir_in(root)?;
                fs::rename(&path, staging.path().join(&name))?;
                staging.close()?;
                Ok(())
            }
        }
    }
}

fn publish(root: &Path, name: &str, populate: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let destination = root.join(name);
    match fs::symlink_metadata(&destination) {
        Ok(_) => bail!("A skill or folder named {name} already exists. Nothing was overwritten."),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    ensure!(
        fs::read_dir(root)?.take(MAX_CATALOG_ENTRIES).count() < MAX_CATALOG_ENTRIES,
        "The skills folder is full. Remove an unused skill or folder first."
    );
    let staging = tempfile::Builder::new()
        .prefix(".install-")
        .tempdir_in(root)?;
    let package = staging.path().join(name);
    fs::create_dir(&package)?;
    populate(&package)?;
    fs::rename(package, destination)?;
    Ok(())
}

fn copy_package(
    source: &Path,
    destination: &Path,
    depth: usize,
    entries: &mut usize,
    bytes: &mut u64,
) -> Result<()> {
    ensure!(depth <= 12, "The skill folder is nested too deeply.");
    for entry in fs::read_dir(source)? {
        *entries = entries
            .checked_sub(1)
            .context("The skill folder contains too many files.")?;
        let entry = entry?;
        let kind = entry.file_type()?;
        let dest = destination.join(entry.file_name());
        if kind.is_dir() {
            fs::create_dir(&dest)?;
            copy_package(&entry.path(), &dest, depth + 1, entries, bytes)?;
        } else if kind.is_file() {
            let mut source = File::open(entry.path())?.take(*bytes + 1);
            let mut target = File::create(dest)?;
            let copied = std::io::copy(&mut source, &mut target)?;
            *bytes = bytes
                .checked_sub(copied)
                .context("The skill folder exceeds 32 MiB.")?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let executable = source.get_ref().metadata()?.permissions().mode() & 0o111;
                if executable != 0 {
                    let mut permissions = target.metadata()?.permissions();
                    permissions.set_mode(permissions.mode() | executable);
                    target.set_permissions(permissions)?;
                }
            }
        } else {
            bail!("Skill packages cannot contain symbolic links or special files.");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_resources_and_invokes_only_installed_skills() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("skills");
        let source = dir.path().join("checkout");
        fs::create_dir_all(source.join("references")).unwrap();
        fs::write(source.join("SKILL.md"), BUILT_INS[1].1).unwrap();
        fs::write(source.join("references/example.md"), "Example").unwrap();
        Change::Import(source.clone()).apply(&root).unwrap();
        assert!(Change::Import(source.clone()).apply(&root).is_err());
        assert!(root.join("code-review/references/example.md").is_file());
        let catalog = Catalog::scan(&root).unwrap();
        let prompt = catalog
            .expand("/skill:code-review\nreview this\n diff")
            .unwrap();
        assert!(prompt.contains("Read the diff"));
        assert!(prompt.ends_with("review this\n diff"));
        assert!(catalog.expand("Try /skill:code-review").is_none());
        assert!(
            catalog
                .system_suffix(None)
                .unwrap()
                .contains("<name>code-review</name>")
        );
        Change::Uninstall("code-review".into())
            .apply(&root)
            .unwrap();
        assert!(source.join("SKILL.md").is_file());
        assert!(
            Catalog::scan(&root)
                .unwrap()
                .expand("/skill:code-review")
                .is_none()
        );
    }

    fn write_skill(dir: &Path, name: &str, body: &str) {
        fs::create_dir_all(dir.join(name)).unwrap();
        fs::write(
            dir.join(name).join("SKILL.md"),
            format!("---\nname: {name}\ndescription: test skill\n---\n{body}"),
        )
        .unwrap();
    }

    #[test]
    fn merged_scan_picks_up_shared_skills() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("skills");
        let shared = dir.path().join("agents-skills");
        fs::create_dir_all(&root).unwrap();
        write_skill(&shared, "shared-helper", "Shared instructions");
        let catalog = Catalog::scan_merged(&root, &[shared]).unwrap();
        assert!(catalog.shared.contains("shared-helper"));
        assert!(
            catalog
                .expand("/skill:shared-helper")
                .unwrap()
                .contains("Shared instructions")
        );
        assert!(
            catalog
                .system_suffix(None)
                .unwrap()
                .contains("<name>shared-helper</name>")
        );
    }

    #[test]
    fn merged_scan_prefers_root_on_collision() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("skills");
        let shared = dir.path().join("agents-skills");
        fs::create_dir_all(&root).unwrap();
        write_skill(&root, "helper", "Root instructions");
        write_skill(&shared, "helper", "Shared instructions");
        let catalog = Catalog::scan_merged(&root, &[shared]).unwrap();
        assert!(!catalog.shared.contains("helper"));
        assert!(
            catalog
                .expand("/skill:helper")
                .unwrap()
                .contains("Root instructions")
        );
    }

    #[test]
    fn merged_scan_tolerates_missing_shared_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("skills");
        fs::create_dir_all(&root).unwrap();
        let missing = dir.path().join("no-such-dir");
        let catalog = Catalog::scan_merged(&root, &[missing]).unwrap();
        assert!(catalog.installed.is_empty());
        assert!(catalog.shared.is_empty());
    }

    #[test]
    fn detects_agent_created_skills_and_rejects_invalid_packages() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let skill = root.join("personal");
        fs::create_dir(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), "---\nname: personal\ndescription: >-\n  Use for private tasks.\ndisable-model-invocation: true\n---\nInstructions").unwrap();
        fs::create_dir(root.join("unfinished")).unwrap();
        let catalog = Catalog::scan(root).unwrap();
        assert_eq!(catalog.skipped, 1);
        assert!(catalog.system_suffix(None).is_none());
        assert!(
            catalog
                .expand("/skill:personal")
                .unwrap()
                .contains("Instructions")
        );
        assert!(Change::Uninstall("../personal".into()).apply(root).is_err());
        #[cfg(unix)]
        {
            let install_root = root.join("other-skills");
            std::os::unix::fs::symlink(root, skill.join("linked-root")).unwrap();
            assert!(Change::Import(skill).apply(&install_root).is_err());
            assert!(!install_root.join("personal").exists());
        }
    }
}
