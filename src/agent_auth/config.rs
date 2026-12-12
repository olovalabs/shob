use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use jsonc_parser::cst::{CstInputValue, CstObject, CstRootNode};
use serde_json::{Map, Value};
use tempfile::NamedTempFile;

use super::{ID_TAKEN, client::Request, pi_provider, validate_key};

fn home() -> Result<PathBuf, String> {
    std::env::home_dir().ok_or_else(|| "Cannot locate the Pi configuration directory".into())
}

fn override_dir() -> Option<PathBuf> {
    std::env::var_os("PI_CODING_AGENT_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

pub(super) fn agent_dir() -> Result<PathBuf, String> {
    let Some(dir) = override_dir() else {
        if cfg!(test) {
            return Err("Set PI_CODING_AGENT_DIR to a scratch directory for tests.".into());
        }
        return Ok(home()?.join(".pi/agent"));
    };
    if let Ok(relative) = dir.strip_prefix("~") {
        return Ok(home()?.join(relative));
    }
    std::path::absolute(dir).map_err(io_error)
}

fn io_error(error: io::Error) -> String {
    format!("Cannot update Pi configuration: {error}")
}

fn lock_config(dir: &Path) -> Result<File, String> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(dir).map_err(io_error)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(".shob-config.lock"))
        .map_err(io_error)?;
    lock.lock().map_err(io_error)?;
    Ok(lock)
}

fn config_path(dir: &Path, file: &str) -> Result<PathBuf, String> {
    let path = dir.join(file);
    if path.is_symlink() {
        path.canonicalize().map_err(io_error)
    } else {
        Ok(path)
    }
}

fn read_text(path: &Path) -> Result<String, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok("{}\n".into()),
        Err(error) => Err(io_error(error)),
    }
}

fn stage(path: &Path, data: &[u8]) -> Result<NamedTempFile, String> {
    let mut temp =
        NamedTempFile::new_in(path.parent().ok_or("Missing Pi directory")?).map_err(io_error)?;
    temp.write_all(data).map_err(io_error)?;
    temp.as_file().sync_all().map_err(io_error)?;
    Ok(temp)
}

fn models(path: &Path) -> Result<(CstRootNode, CstObject), String> {
    let text = read_text(path)?;
    let root = CstRootNode::parse(text.trim_start_matches('\u{feff}'), &Default::default())
        .map_err(|_| "Invalid Pi models.json")?;
    let providers = root
        .object_value()
        .and_then(|root| root.object_value_or_create("providers"))
        .ok_or("Pi models.json must contain a providers object")?;
    Ok((root, providers))
}

pub fn add_openai_compatible_provider(
    id: &str,
    name: &str,
    endpoint: &str,
    key: &str,
    model_ids: &[String],
) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err(
            "Use a provider ID with 1–128 letters, numbers, hyphens, or underscores.".into(),
        );
    }
    if pi_provider(id) != id
        || crate::acp_agents::by_id(id).is_some()
        || matches!(id, "__proto__" | "constructor" | "prototype")
    {
        return Err(ID_TAKEN.into());
    }
    if name.trim().is_empty() || name.len() > 256 {
        return Err("Enter a provider name (up to 256 characters).".into());
    }
    let url = url::Url::parse(endpoint).map_err(|_| "Enter a valid HTTP or HTTPS endpoint URL.")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || endpoint.len() > 4096
    {
        return Err(
            "Use an HTTP or HTTPS base URL without credentials, a query, or a fragment.".into(),
        );
    }
    validate_key(key)?;
    if model_ids.is_empty()
        || model_ids.len() > 128
        || model_ids.iter().any(|m| {
            m.is_empty() || m.len() > 256 || m.chars().any(char::is_whitespace) || m.contains('\0')
        })
    {
        return Err(
            "Enter 1–128 model IDs, separated by commas or newlines (up to 256 characters each)."
                .into(),
        );
    }
    let mut seen = HashSet::new();
    let entries = model_ids
        .iter()
        .filter(|id| seen.insert(id.as_str()))
        .map(|id| CstInputValue::Object(vec![("id".into(), id.as_str().into())]))
        .collect();
    let definition = CstInputValue::Object(vec![
        ("name".into(), name.trim().into()),
        ("baseUrl".into(), url.as_str().trim_end_matches('/').into()),
        ("api".into(), "openai-completions".into()),
        ("authHeader".into(), true.into()),
        ("models".into(), CstInputValue::Array(entries)),
    ]);
    prepare_pi_config()?;
    let dir = agent_dir()?;
    let _lock = lock_config(&dir)?;
    let path = config_path(&dir, "models.json")?;
    let (root, providers) = models(&path)?;
    if providers.get(id).is_some() {
        return Err(ID_TAKEN.into());
    }
    providers.append(id, definition);
    let temp = stage(&path, root.to_string().as_bytes())?;
    // Compose and authenticate against the staged file before publishing the endpoint.
    Request {
        key: Some(key),
        models_path: Some(temp.path()),
        ..Request::new("add", id)
    }
    .run()?;
    if let Err(error) = temp.persist(path) {
        super::disconnect_provider(id)?;
        return Err(io_error(error.error));
    }
    Ok(())
}

pub fn remove_custom_provider(id: &str) -> Result<(), String> {
    prepare_pi_config()?;
    let dir = agent_dir()?;
    let _lock = lock_config(&dir)?;
    let path = config_path(&dir, "models.json")?;
    let (root, providers) = models(&path)?;
    providers
        .get(id)
        .ok_or("No such provider in Pi models.json")?
        .remove();
    let temp = stage(&path, root.to_string().as_bytes())?;
    Request::new("remove", id).run()?;
    temp.persist(path).map_err(|error| io_error(error.error))?;
    Ok(())
}

pub(crate) fn prepare_pi_config() -> Result<(), String> {
    // An explicit Pi directory is an isolation boundary, never an import destination.
    if cfg!(test) || override_dir().is_some() {
        return Ok(());
    }
    let legacy = match std::env::var_os("SHOB_CODING_AGENT_DIR") {
        Some(path) => {
            let dir = PathBuf::from(path);
            if !dir.is_absolute() {
                return Err("SHOB_CODING_AGENT_DIR must be absolute".into());
            }
            dir
        }
        None => {
            let root = home()?.join(".shob");
            let nested = root.join("agent");
            if has_config(&nested) { nested } else { root }
        }
    };
    if !has_config(&legacy) {
        return Ok(());
    }
    migrate(&legacy, &agent_dir()?)
}

fn has_config(dir: &Path) -> bool {
    dir.join("auth.json").is_file() || dir.join("models.json").is_file()
}

fn credential_store(path: &Path) -> Result<Map<String, Value>, String> {
    let text = read_text(path)?;
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|_| format!("Invalid authentication data in {}", path.display()))
}

// Pi uses proper-lockfile, a directory next to the resolved auth.json path.
struct AuthLock(PathBuf);

impl Drop for AuthLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

fn migrate(legacy: &Path, dir: &Path) -> Result<(), String> {
    let marker = dir.join(".shob-import-v1");
    if marker.try_exists().map_err(io_error)? {
        return Ok(());
    }
    let _lock = lock_config(dir)?;
    if marker.try_exists().map_err(io_error)? {
        return Ok(());
    }
    let auth_path = config_path(dir, "auth.json")?;
    let lock_path = auth_path.with_added_extension("lock");
    fs::create_dir(&lock_path).map_err(io_error)?;
    let _auth_lock = AuthLock(lock_path);
    let mut auth = credential_store(&auth_path)?;
    let models_path = config_path(dir, "models.json")?;
    let (root, providers) = models(&models_path)?;
    let legacy_auth = credential_store(&legacy.join("auth.json"))?;
    let text = read_text(&legacy.join("models.json"))?;
    let old_models: Value = jsonc_parser::parse_to_serde_value(
        text.trim_start_matches('\u{feff}'),
        &Default::default(),
    )
    .map_err(|_| "Invalid Shob models.json")?;
    let old_providers = old_models.get("providers").and_then(Value::as_object);
    let mut changed_models = false;
    let mut changed_auth = false;
    let ids = legacy_auth
        .keys()
        .chain(old_providers.into_iter().flat_map(|p| p.keys()));
    for id in ids {
        let target = pi_provider(id);
        // Never combine a credential with an endpoint from the other installation.
        if auth.contains_key(target) || providers.get(target).is_some() {
            continue;
        }
        if let Some(entry) = old_providers.and_then(|p| p.get(id)) {
            providers.append(target, cst_value(entry));
            changed_models = true;
        }
        if let Some(credential) = legacy_auth.get(id).and_then(|c| credential(target, c)) {
            auth.insert(target.to_owned(), credential);
            changed_auth = true;
        }
    }
    if changed_models {
        stage(&models_path, root.to_string().as_bytes())?
            .persist(models_path)
            .map_err(|error| io_error(error.error))?;
    }
    if changed_auth {
        let data = serde_json::to_vec_pretty(&auth).map_err(|_| "Cannot encode Pi credentials")?;
        stage(&auth_path, &data)?
            .persist(auth_path)
            .map_err(|error| io_error(error.error))?;
    }
    // Logout and removal must not import a provider again on the next launch.
    File::create_new(marker).map_err(io_error)?;
    Ok(())
}

fn cst_value(value: &Value) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(b) => (*b).into(),
        Value::Number(n) => CstInputValue::Number(n.to_string()),
        Value::String(s) => s.as_str().into(),
        Value::Array(a) => CstInputValue::Array(a.iter().map(cst_value).collect()),
        Value::Object(o) => {
            CstInputValue::Object(o.iter().map(|(k, v)| (k.clone(), cst_value(v))).collect())
        }
    }
}

fn credential(provider: &str, old: &Value) -> Option<Value> {
    match old.get("type")?.as_str()? {
        "api_key" => return Some(old.clone()),
        "oauth" if matches!(provider, "anthropic" | "github-copilot" | "openai-codex") => {}
        _ => return None,
    }
    let mut value = old.clone();
    let refresh = old.get("refresh")?.as_str()?;
    if let Ok(wrapper) = serde_json::from_str::<Value>(refresh)
        && wrapper.get("native_auth") == Some(&Value::from(1))
    {
        value["refresh"] = wrapper.get("refresh")?.clone();
        if let Ok(access) = serde_json::from_str::<Value>(old.get("access")?.as_str()?)
            && let Some(token) = access.get("token")
        {
            value["access"] = token.clone();
        }
        for field in ["accountId", "email", "enterpriseUrl"] {
            if let Some(extra) = wrapper.get("extra").and_then(|o| o.get(field)) {
                value[field] = extra.clone();
            }
        }
    }
    // Shob stored Unix seconds, Pi uses Unix milliseconds.
    let expires = old.get("expires")?.as_i64()?;
    if expires < 100_000_000_000 {
        value["expires"] = Value::from(expires.checked_mul(1000)?);
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn migration_keeps_endpoints_paired_and_does_not_undo_logout() {
        let source = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        let auth = dest.path().join("auth.json");
        let models = dest.path().join("models.json");
        fs::write(&auth, r#"{"a":{"type":"api_key","key":"existing"}}"#).unwrap();
        fs::write(
            &models,
            "{\n// keep\n\"providers\":{\"b\":{\"baseUrl\":\"https://b.test\"}}}",
        )
        .unwrap();
        fs::write(
            source.path().join("models.json"),
            r#"{"providers":{"a":{"baseUrl":"https://other.test"},"added":{"api":"openai-completions","baseUrl":"https://added.test","models":[{"id":"one"}]}}}"#,
        )
        .unwrap();
        fs::write(
            source.path().join("auth.json"),
            json!({
                "b": {"type":"api_key","key":"wrong-endpoint"},
                "added": {"type":"api_key","key":"custom"},
                "openai-codex": {
                    "type":"oauth", "expires":1800000000,
                    "access":json!({"token":"example"}).to_string(),
                    "refresh":json!({"native_auth":1,"refresh":"next","extra":{"accountId":"acct"}}).to_string()
                }
            })
            .to_string(),
        )
        .unwrap();
        migrate(source.path(), dest.path()).unwrap();
        let saved = credential_store(&auth).unwrap();
        assert_eq!(saved["a"]["key"], "existing");
        assert!(!saved.contains_key("b"));
        assert_eq!(saved["added"]["key"], "custom");
        assert_eq!(
            saved["openai-codex"],
            json!({
                "type":"oauth", "expires":1800000000000_i64, "access":"example", "refresh":"next", "accountId":"acct"
            })
        );
        let text = fs::read_to_string(models).unwrap();
        assert!(text.contains("// keep"));
        assert!(!text.contains("other.test"));
        assert!(text.contains("added.test"));
        fs::write(&auth, "{}").unwrap();
        migrate(source.path(), dest.path()).unwrap();
        assert!(credential_store(&auth).unwrap().is_empty());
    }
}
