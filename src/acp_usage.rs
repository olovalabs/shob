use std::io::Read as _;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;
use smol::io::AsyncReadExt as _;
use smol::process::{Command, Stdio};

use crate::acp_agents::{OMP_ID, OPENCODE_ID};
use crate::acp_session::{AccountUsage, AccountUsageWindow};

const MAX_OUTPUT: u64 = 512 * 1024;

#[derive(Default)]
pub(crate) enum Usage {
    #[default]
    Idle,
    Checking(Option<AccountUsage>),
    Ready(AccountUsage),
    Unavailable(String),
}

pub(crate) fn supports_account_usage(id: &str) -> bool {
    matches!(id, OPENCODE_ID | OMP_ID | "acp-antigravity" | "acp-codex")
}

pub(crate) async fn check(id: &str, path: &Path) -> Usage {
    let result = match id {
        "acp-codex" => crate::acp_session::codex_account_usage(path).await.map_err(
            |_| "Codex could not report account limits. Check the CLI installation and sign-in.",
        ),
        "acp-antigravity" => cli_json(path, &["usage", "--json"])
            .await
            .and_then(|value| antigravity_usage(&value)),
        OMP_ID => cli_json(path, &["usage", "--json", "--redact", "--no-extensions"])
            .await
            .and_then(|value| omp_usage(&value)),
        OPENCODE_ID => smol::unblock(opencode_usage).await,
        _ => return Usage::Idle,
    };
    match result {
        Ok(usage) => Usage::Ready(usage),
        Err(reason) => Usage::Unavailable(reason.into()),
    }
}

pub(crate) async fn cli_output(
    path: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<Vec<u8>, &'static str> {
    let cwd = smol::unblock(tempfile::tempdir)
        .await
        .map_err(|_| "Could not create a scratch directory.")?;
    let work = async {
        let mut child = Command::new(path)
            .args(args)
            .current_dir(cwd.path())
            .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| "Could not start the CLI.")?;
        let mut output = Vec::new();
        child
            .stdout
            .take()
            .ok_or("CLI did not provide output.")?
            .take(MAX_OUTPUT + 1)
            .read_to_end(&mut output)
            .await
            .map_err(|_| "Could not read the CLI response.")?;
        if output.len() as u64 > MAX_OUTPUT {
            return Err("CLI response exceeded the size limit.");
        }
        if !child.status().await.is_ok_and(|status| status.success()) {
            return Err("CLI check failed. Check the installed version and sign-in.");
        }
        Ok(output)
    };
    smol::future::race(work, async {
        smol::Timer::after(timeout).await;
        Err("CLI check timed out.")
    })
    .await
}

async fn cli_json(path: &Path, args: &[&str]) -> Result<Value, &'static str> {
    let output = cli_output(path, args, Duration::from_secs(15)).await?;
    serde_json::from_slice(&output).map_err(|_| "CLI did not return a usage report.")
}

fn time(value: &Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value.as_str()?)
        .ok()
        .map(|date| date.timestamp())
}

fn antigravity_usage(value: &Value) -> Result<AccountUsage, &'static str> {
    let command = &value["command"];
    if value["status"] != "SUCCESS" || value["num_turns"] != 0 || command["name"] != "usage" {
        return Err("Antigravity did not return a native quota report.");
    }
    let groups = command["data"]["groups"]
        .as_array()
        .ok_or("Antigravity’s quota report had no groups.")?;
    let mut windows = Vec::new();
    for group in groups.iter().take(32) {
        let Some(name) = group["name"].as_str() else {
            continue;
        };
        for bucket in group["buckets"].as_array().into_iter().flatten().take(16) {
            if bucket["disabled"] == true {
                continue;
            }
            let Some(fraction) = bucket["remaining_fraction"].as_f64() else {
                continue;
            };
            let (label, duration_mins) = match bucket["window"].as_str() {
                Some("5h") => ("5h", Some(300)),
                Some("weekly") => ("Weekly", Some(10080)),
                _ => (bucket["name"].as_str().unwrap_or("Limit"), None),
            };
            let label = if matches!(bucket["id"].as_str(), Some("gemini-5h" | "gemini-weekly")) {
                label.to_owned()
            } else {
                format!("{name} {label}")
            };
            windows.push(AccountUsageWindow {
                label: label.chars().take(96).collect(),
                used_percent: ((1.0 - fraction) * 100.0).clamp(0.0, 100.0),
                resets_at: time(&bucket["reset_time"]),
                duration_mins,
            });
        }
    }
    Ok(AccountUsage {
        plan: None,
        windows,
    })
}

fn omp_usage(value: &Value) -> Result<AccountUsage, &'static str> {
    let reports = value["reports"]
        .as_array()
        .ok_or("Oh My Pi did not return a usage report.")?;
    let mut windows = Vec::new();
    for (index, report) in reports.iter().take(32).enumerate() {
        let provider = report["provider"].as_str().unwrap_or("Provider");
        let prefix = if reports
            .iter()
            .filter(|other| other["provider"] == report["provider"])
            .take(2)
            .count()
            > 1
        {
            format!("{provider} #{}", index + 1)
        } else {
            provider.to_owned()
        };
        for limit in report["limits"].as_array().into_iter().flatten().take(16) {
            let amount = &limit["amount"];
            let Some(used) = amount["usedFraction"]
                .as_f64()
                .or_else(|| Some(1.0 - amount["remainingFraction"].as_f64()?))
                .or_else(|| {
                    let cap = amount["limit"].as_f64().filter(|cap| *cap > 0.0)?;
                    Some(amount["used"].as_f64()? / cap)
                })
            else {
                continue;
            };
            let window = &limit["window"];
            let label = window["label"]
                .as_str()
                .or_else(|| limit["label"].as_str())
                .unwrap_or("Limit");
            windows.push(AccountUsageWindow {
                label: format!("{prefix} · {label}").chars().take(96).collect(),
                used_percent: (used * 100.0).clamp(0.0, 100.0),
                resets_at: window["resetsAt"].as_i64().map(|ms| ms / 1000),
                duration_mins: window["durationMs"].as_u64().map(|ms| ms / 60_000),
            });
        }
    }
    Ok(AccountUsage {
        plan: None,
        windows,
    })
}

fn opencode_usage() -> Result<AccountUsage, &'static str> {
    let home = directories::BaseDirs::new().ok_or("OpenCode’s data directory was not found.")?;
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.home_dir().join(".local/share"));
    let file = match std::fs::File::open(data.join("opencode/auth.json")) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(empty_usage()),
        Err(_) => return Err("Could not read the OpenCode Go sign-in."),
    };
    let auth = read_json(file).ok_or("Could not read the OpenCode Go sign-in.")?;
    let Some(key) = auth["opencode-go"]["key"]
        .as_str()
        .filter(|key| !key.is_empty())
    else {
        return Ok(empty_usage());
    };
    let response = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .and_then(|client| {
            client
                .get("https://opencode.ai/zen/go/v1/usage")
                .bearer_auth(key)
                .send()
        })
        .map_err(|_| "Could not reach the OpenCode Go usage API.")?;
    match response.status().as_u16() {
        401 => return Err("Sign in again with OpenCode Go."),
        403 => return Ok(empty_usage()),
        200 => {}
        _ => return Err("The OpenCode Go usage API returned an error."),
    }
    let value = read_json(response).ok_or("Invalid OpenCode Go usage response.")?;
    let usage = parse_opencode_usage(&value);
    if usage.windows.is_empty() {
        return Err("OpenCode Go did not report any usage windows.");
    }
    Ok(usage)
}

fn parse_opencode_usage(value: &Value) -> AccountUsage {
    let windows = [
        ("rolling", "5h", 300),
        ("weekly", "Weekly", 10080),
        ("monthly", "Monthly", 43200),
    ]
    .into_iter()
    .filter_map(|(key, label, duration)| {
        let window = &value["usage"][key];
        Some(AccountUsageWindow {
            label: label.into(),
            used_percent: window["percent"].as_f64()?.clamp(0.0, 100.0),
            resets_at: time(&window["resetsAt"]),
            duration_mins: Some(duration),
        })
    })
    .collect();
    AccountUsage {
        plan: Some("Go".into()),
        windows,
    }
}

fn read_json(reader: impl std::io::Read) -> Option<Value> {
    let mut bytes = Vec::new();
    reader.take(MAX_OUTPUT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_OUTPUT {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

fn empty_usage() -> AccountUsage {
    AccountUsage {
        plan: None,
        windows: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn acp_quota_readers_keep_account_windows_and_reject_non_usage_reports() {
        let mut agy = json!({
            "status": "SUCCESS", "num_turns": 0,
            "command": {"name": "usage", "data": {"groups": [{"name": "Gemini", "buckets": [
                {"id":"gemini-5h","window":"5h","remaining_fraction":0.75,"reset_time":"2026-12-11T00:00:00Z"},
                {"id":"gemini-weekly","window":"weekly","remaining_fraction":0.1,"disabled":true}
            ]}]}}
        });
        let agy_windows = antigravity_usage(&agy).unwrap().windows;
        assert_eq!(agy_windows.len(), 1);
        assert_eq!(agy_windows[0].label, "5h");
        assert_eq!(agy_windows[0].used_percent, 25.0);
        assert_eq!(agy_windows[0].resets_at, Some(1796947200));
        agy["num_turns"] = json!(1);
        assert!(antigravity_usage(&agy).is_err());

        let omp = omp_usage(&json!({"reports":[
            {"provider":"anthropic","metadata":{"email":"not displayed"},"limits":[
                {"amount":{"usedFraction":0.4},"window":{"label":"5h","durationMs":18000000,"resetsAt":1796947200000i64}}
            ]},
            {"provider":"anthropic","limits":[
                {"amount":{"remainingFraction":0.25},"window":{"label":"Weekly"}}
            ]}
        ]})).unwrap();
        assert_eq!(omp.windows.len(), 2);
        assert_eq!(omp.windows[0].label, "anthropic #1 · 5h");
        assert_eq!(omp.windows[0].resets_at, Some(1796947200));
        assert_eq!(omp.windows[0].duration_mins, Some(300));
        assert_eq!(omp.windows[1].used_percent, 75.0);

        let opencode = parse_opencode_usage(&json!({"usage": {
            "rolling": {"percent": 0}, "weekly": {"percent": 85}, "monthly": {}
        }}));
        assert_eq!(opencode.plan.as_deref(), Some("Go"));
        assert_eq!(opencode.windows.len(), 2);
        assert_eq!(opencode.windows[0].used_percent, 0.0);
        assert_eq!(opencode.windows[1].used_percent, 85.0);
        assert!(!supports_account_usage(crate::acp_agents::PI_ID));
    }

    #[cfg(unix)]
    #[test]
    fn acp_quota_check_uses_the_discovered_cli_and_its_native_command() {
        use std::os::unix::fs::PermissionsExt as _;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("agy");
        std::fs::write(&path, r#"#!/bin/sh
test "$*" = 'usage --json' && printf '%s\n' '{"status":"SUCCESS","num_turns":0,"command":{"name":"usage","data":{"groups":[{"name":"Gemini","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.5}]}]}}}'
"#).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let Usage::Ready(usage) = smol::block_on(check("acp-antigravity", &path)) else {
            panic!("detected CLI did not return account usage");
        };
        assert_eq!(usage.windows[0].used_percent, 50.0);
    }
}
