use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::{fs, io};

use super::Instance;
use crate::{acp_agents, paths};

pub(super) fn sync(previous: &[Instance], current: &[Instance]) {
    if previous.is_empty() && current.is_empty() {
        return;
    }
    let dirs = paths::acp_bin_dir().and_then(|bin| {
        std::path::absolute(paths::data_dir()).map(|root| (bin, root.join("acp-tools")))
    });
    match dirs {
        Ok((bin, tools)) => sync_in(
            previous,
            current,
            &bin,
            &tools,
            &acp_agents::search_dirs().collect::<Vec<_>>(),
        ),
        Err(error) => eprintln!("Cannot locate ACP command directory: {error}"),
    }
}

fn managed<'a>(instance: &'a Instance, tools: &Path) -> Option<(&'a str, &'a Path, PathBuf)> {
    let id = instance.registry_id.as_deref()?;
    let version = instance.version.as_deref()?;
    let target = Path::new(&instance.launch.command);
    let relative = target.strip_prefix(tools).ok()?;
    let mut parts = relative.components();
    let stage = parts.next()?.as_os_str().to_str()?;
    if !stage.starts_with(&format!("{id}-{version}-"))
        || !parts.all(|part| matches!(part, Component::Normal(_)))
    {
        return None;
    }
    #[cfg(unix)]
    let name = target.file_name()?.to_str()?;
    #[cfg(windows)]
    let name = target.file_stem()?.to_str()?;
    (name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)))
    .then(|| (name, target, tools.join(stage)))
}

fn valid_target(target: &Path, root: &Path) -> bool {
    !root.is_symlink()
        && acp_agents::is_executable(target)
        && root.canonicalize().is_ok_and(|root| {
            target
                .canonicalize()
                .is_ok_and(|path| path.starts_with(root))
        })
}

fn sync_in(
    previous: &[Instance],
    current: &[Instance],
    bin: &Path,
    tools: &Path,
    dirs: &[PathBuf],
) {
    if tools.is_symlink() {
        return;
    }
    // The last configured account supplies the CLI. Removing it reveals the previous one.
    let mut commands = BTreeMap::new();
    for (entries, active) in [(previous, false), (current, true)] {
        for instance in entries {
            let Some((name, target, root)) = managed(instance, tools) else {
                continue;
            };
            let targets = commands.entry(name).or_insert((None, None));
            if targets.0.is_none() && owns(&alias_path(bin, name), target) {
                targets.0 = Some(target);
            }
            if active && valid_target(target, &root) {
                targets.1 = Some(target);
            }
        }
    }
    for (name, (existing, desired)) in commands {
        let alias = alias_path(bin, name);
        let desired = desired.filter(|_| {
            !dirs.iter().any(|dir| {
                acp_agents::executable_in(dir, name).is_some_and(|other| {
                    other != alias && !existing.is_some_and(|target| owns(&other, target))
                })
            })
        });
        if existing == desired {
            continue;
        }
        if let Err(error) = publish(&alias, existing, desired) {
            eprintln!("Cannot sync ACP command {}: {error}", alias.display());
        }
    }
}

fn alias_path(bin: &Path, name: &str) -> PathBuf {
    #[cfg(windows)]
    return bin.join(format!("{name}.cmd"));
    #[cfg(unix)]
    bin.join(name)
}

fn publish(alias: &Path, existing: Option<&Path>, desired: Option<&Path>) -> io::Result<()> {
    if let Some(target) = existing
        && owns(alias, target)
    {
        fs::remove_file(alias)?;
    }
    let Some(target) = desired else {
        return Ok(());
    };
    let bin = alias.parent().unwrap();
    fs::create_dir_all(bin)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, alias)
    }
    #[cfg(windows)]
    {
        use io::Write;
        let mut temp = tempfile::NamedTempFile::new_in(bin)?;
        temp.write_all(launcher(target).as_bytes())?;
        temp.persist_noclobber(alias)?;
        Ok(())
    }
}

#[cfg(unix)]
fn owns(alias: &Path, target: &Path) -> bool {
    fs::read_link(alias).is_ok_and(|path| path == target)
}

#[cfg(unix)]
pub(crate) fn is_alias(path: &Path) -> bool {
    fs::read_link(path).is_ok_and(|target| {
        std::path::absolute(paths::data_dir())
            .is_ok_and(|root| target.starts_with(root.join("acp-tools")))
    })
}

#[cfg(windows)]
const HEADER: &str = "@rem Shob ACP command\r\n@setlocal DisableDelayedExpansion\r\n";

#[cfg(windows)]
fn launcher(target: &Path) -> String {
    let target = target.to_string_lossy().replace('%', "%%");
    format!("{HEADER}@\"{target}\" %*\r\n")
}

#[cfg(windows)]
fn owns(alias: &Path, target: &Path) -> bool {
    let expected = launcher(target);
    fs::symlink_metadata(alias).is_ok_and(|m| m.is_file() && m.len() == expected.len() as u64)
        && fs::read(alias).is_ok_and(|bytes| bytes == expected.as_bytes())
}

#[cfg(windows)]
pub(crate) fn is_alias(path: &Path) -> bool {
    use io::Read;
    let mut bytes = [0; HEADER.len()];
    path.extension().is_some_and(|ext| ext == "cmd")
        && fs::File::open(path)
            .and_then(|mut file| file.read_exact(&mut bytes))
            .is_ok()
        && bytes == HEADER.as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install(tools: &Path, version: &str) -> Instance {
        let stage = tools.join(format!("cline-{version}-example"));
        let bin = stage.join("node_modules/.bin");
        fs::create_dir_all(&bin).unwrap();
        let command = alias_path(&bin, "cline");
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            let js = stage.join("node_modules/cli.js");
            fs::write(&js, b"#!/usr/bin/env node\n").unwrap();
            fs::set_permissions(js, fs::Permissions::from_mode(0o755)).unwrap();
            symlink("../cli.js", &command).unwrap();
        }
        #[cfg(windows)]
        fs::write(&command, "@echo off").unwrap();
        Instance {
            registry_id: Some("cline".into()),
            version: Some(version.into()),
            launch: super::super::Launch {
                command: command.to_str().unwrap().into(),
                args: vec!["--acp".into()],
                env: BTreeMap::from([("PROFILE".into(), "private".into())]),
            },
            ..Instance::default()
        }
    }

    #[test]
    fn managed_commands_follow_updates_duplicates_and_removal() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        let tools = tmp.path().join("acp-tools");
        let alias = alias_path(&bin, "cline");
        let sync = |old: &[Instance], new: &[Instance]| {
            sync_in(old, new, &bin, &tools, std::slice::from_ref(&bin));
        };
        let accounts = [install(&tools, "1"), install(&tools, "2")];
        let first = &accounts[..1];
        let second = &accounts[1..];
        sync(&[], first);
        assert!(owns(&alias, Path::new(&first[0].launch.command)));
        sync(first, second);
        assert!(owns(&alias, Path::new(&second[0].launch.command)));
        sync(&[], &accounts);
        sync(&accounts, first);
        assert!(owns(&alias, Path::new(&first[0].launch.command)));
        sync(first, &[]);
        assert!(!alias.exists());
        let mut custom = first[0].clone();
        custom.registry_id = None;
        sync(&[], &[custom]);
        assert!(!alias.exists());
    }

    #[test]
    fn unrelated_commands_are_never_replaced_removed_or_shadowed() {
        let tmp = tempfile::tempdir().unwrap();
        let tools = tmp.path().join("acp-tools");
        let bin = tmp.path().join("bin");
        let alias = alias_path(&bin, "cline");
        let account = [install(&tools, "1")];
        let other = install(&tmp.path().join("other"), "1");
        let command = Path::new(&other.launch.command);
        let dirs = [command.parent().unwrap().to_owned()];
        sync_in(&[], &account, &bin, &tools, &dirs);
        assert!(!alias.exists());
        fs::create_dir_all(&bin).unwrap();
        fs::write(&alias, "user").unwrap();
        sync_in(&[], &account, &bin, &tools, &[]);
        sync_in(&account, &[], &bin, &tools, &[]);
        assert_eq!(fs::read_to_string(&alias).unwrap(), "user");

        #[cfg(unix)]
        {
            let managed = Path::new(&account[0].launch.command);
            fs::remove_file(&alias).unwrap();
            fs::remove_file(managed).unwrap();
            std::os::unix::fs::symlink(command, managed).unwrap();
            sync_in(&[], &account, &bin, &tools, &[]);
            assert!(!alias.is_symlink());
        }
    }
}
