use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use engine_cli::config::{AuthStore, Credential};
use engine_runtime::config::ModelsConfig;
use rusqlite::limits::Limit;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use tempfile::NamedTempFile;

#[path = "credential_import_oauth.rs"]
mod oauth;
#[path = "credential_import_sealed.rs"]
mod sealed;

const AUTH_FILE: &str = "auth.json";
const MODELS_FILE: &str = "models.json";
const MAX_MODELS_FILE: u64 = 256 * 1024;
const MAX_PROVIDERS: usize = 128;
const IMPORT_MARKER: &str = ".credential-imported";
const MAX_ROWS: usize = 1_024;
const MAX_PROVIDER_BYTES: usize = 256;
const MAX_DATA_BYTES: usize = 32 * 1024;
const MAX_KEY_BYTES: usize = 4 * 1024;
const MAX_SQLITE_VALUE_BYTES: i32 = 1024 * 1024;
const PROGRESS_INTERVAL: i32 = 1_000;
const MAX_PROGRESS_TICKS: usize = 1_000;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct CredentialImportCounts {
    pub(crate) imported: usize,
    /// Active, unsealed API-key rows not represented in the native store.
    pub(crate) skipped: usize,
    pub(crate) oauth_imported: usize,
    pub(crate) oauth_skipped: usize,
    pub(crate) sealed_imported: usize,
    pub(crate) sealed_skipped: usize,
    pub(crate) oauth_unportable: BTreeMap<&'static str, BTreeMap<&'static str, usize>>,
    pub(crate) providers_imported: usize,
    pub(crate) providers_skipped: usize,
}

/// Explicit bootstrap for a caller-selected, existing scratch native directory.
/// Never discovers or merges into existing native stores.
/// A credential-free marker prevents a second import even if auth.json is deleted.
pub(crate) fn import_credentials(
    source_db: &Path,
    native_dir: &Path,
    source_models: Option<&Path>,
    unlock: Option<&mut dyn Read>,
) -> Result<CredentialImportCounts> {
    ensure!(
        native_dir
            .symlink_metadata()
            .context("inspect native credential directory")?
            .is_dir(),
        "native credential destination is not a directory"
    );
    let native_dir = native_dir
        .canonicalize()
        .context("resolve native credential directory")?;
    ensure!(
        source_db
            .symlink_metadata()
            .context("inspect runtime credential database")?
            .is_file(),
        "runtime credential source is not a regular file"
    );
    let source_db = source_db
        .canonicalize()
        .context("resolve runtime credential database")?;
    let target = native_dir.join(AUTH_FILE);
    let marker = native_dir.join(IMPORT_MARKER);
    require_absent(&target, "native auth.json already exists")?;
    require_absent(&marker, "native credential import has already been used")?;

    let models_target = native_dir.join(MODELS_FILE);
    let mut counts = CredentialImportCounts::default();
    let mut rejected_routes = BTreeSet::new();
    let models = if let Some(source_models) = source_models {
        require_absent(&models_target, "native models.json already exists")?;
        Some(read_models(
            source_models,
            &source_db,
            &mut rejected_routes,
            &mut counts,
        )?)
    } else {
        None
    };
    let unlock = unlock.map(sealed::UnlockKey::read).transpose()?;
    let mut credentials = CredentialRows {
        keys: AuthStore::new(),
        counts,
        imported_oauth: false,
        models: models.as_ref(),
        rejected_routes: &rejected_routes,
        unlock: unlock.as_ref(),
    };
    credentials.read(&source_db)?;
    if credentials.imported_oauth {
        // An existing models.json may override a verified OAuth route.
        require_absent(
            &models_target,
            "cannot import OAuth into an existing native models.json",
        )?;
    }
    let CredentialRows { keys, counts, .. } = credentials;
    drop(unlock);
    let models = models
        .map(|models| stage_json(&native_dir, |out| serde_json::to_writer(out, &models)))
        .transpose()?;
    let staged = stage_json(&native_dir, |out| serde_json::to_writer(out, &keys))?;
    drop(keys);
    #[cfg(unix)]
    let directory =
        fs::File::open(&native_dir).context("open native credential directory for sync")?;

    // Claim the import before making any credentials visible. Once claimed we
    // fail closed, including if an external writer wins the publication race.
    require_absent(&target, "native auth.json already exists")?;
    let mut marker_options = OpenOptions::new();
    marker_options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        marker_options.mode(0o600);
    }
    marker_options
        .open(marker)
        .context("claim one-shot native credential import")?
        .sync_all()
        .context("sync native credential import marker")?;
    #[cfg(unix)]
    directory
        .sync_all()
        .context("sync credential import marker directory entry")?;
    if let Some(models) = models {
        models
            .persist_noclobber(models_target)
            .context("publish native models.json without replacing it")?;
        #[cfg(unix)]
        directory
            .sync_all()
            .context("sync native models.json directory entry")?;
    }
    staged
        .persist_noclobber(target)
        .context("publish native auth.json without replacing it")?;
    #[cfg(unix)]
    directory
        .sync_all()
        .context("sync native auth.json directory entry")?;
    Ok(counts)
}

fn stage_json(
    dir: &Path,
    serialize: impl FnOnce(&mut dyn Write) -> serde_json::Result<()>,
) -> Result<NamedTempFile> {
    let mut staged = NamedTempFile::new_in(dir).context("stage imported configuration")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staged
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    {
        let mut output = BufWriter::new(staged.as_file_mut());
        serialize(&mut output).context("serialize imported configuration")?;
        output.write_all(b"\n")?;
        output.flush().context("flush imported configuration")?;
    }
    staged
        .as_file()
        .sync_all()
        .context("sync imported configuration")?;
    Ok(staged)
}

fn read_models(
    path: &Path,
    source_db: &Path,
    rejected_routes: &mut BTreeSet<String>,
    counts: &mut CredentialImportCounts,
) -> Result<ModelsConfig> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        "runtime model source is not a regular file"
    );
    let path = path.canonicalize()?;
    ensure!(
        path.parent() == source_db.parent(),
        "model and credential sources must come from the same directory"
    );
    let mut source = Vec::new();
    fs::File::open(path)?
        .take(MAX_MODELS_FILE + 1)
        .read_to_end(&mut source)?;
    ensure!(
        source.len() as u64 <= MAX_MODELS_FILE,
        "runtime model configuration is too large"
    );
    use yaml_serde::Value as Yaml;
    let yaml: Yaml = yaml_serde::from_slice(&source)
        .map_err(|_| anyhow!("invalid runtime model configuration"))?;
    let raw = match yaml {
        Yaml::Mapping(mut root) => root.remove("providers").unwrap_or(Yaml::Null),
        Yaml::Null => Yaml::Null,
        _ => bail!("invalid runtime model configuration"),
    };
    let raw = match raw {
        Yaml::Null => return Ok(ModelsConfig::default()),
        Yaml::Mapping(providers) if providers.len() <= MAX_PROVIDERS => providers,
        _ => bail!("invalid runtime provider map"),
    };
    let mut models = ModelsConfig::default();
    for (id, definition) in raw {
        let Yaml::String(id) = id else {
            counts.providers_skipped += 1;
            continue;
        };
        let provider = serde_json::to_value(definition)
            .map_err(anyhow::Error::from)
            .and_then(|definition| super::custom_providers::import_definition(&id, definition));
        match provider {
            Ok(provider) => {
                models.providers.insert(id, provider);
                counts.providers_imported += 1;
            }
            Err(_) => {
                counts.providers_skipped += 1;
                // A credential for a skipped route must not be used against a different endpoint.
                rejected_routes.insert(id);
            }
        }
    }
    Ok(models)
}

fn require_absent(path: &Path, exists: &'static str) -> Result<()> {
    match path.symlink_metadata() {
        Ok(_) => bail!(exists),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).context("inspect native credential destination"),
    }
}

// SQLite diagnostics can contain source-controlled schema text. Keep only the
// operation and SQLite's fixed error code rather than exposing that text.
fn sql<T>(result: rusqlite::Result<T>, operation: &'static str) -> Result<T> {
    result.map_err(|error| match error.sqlite_error_code() {
        Some(code) => anyhow!("{operation}: {code:?}"),
        None => anyhow!("{operation}"),
    })
}

fn read_snapshot(path: &Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    // Use normal SQLite locking and WAL snapshot semantics; immutable mode
    // assumes no writers and can produce an incorrect snapshot of a live DB.
    let db = sql(
        Connection::open_with_flags(path, flags),
        "open runtime credential database read-only",
    )?;
    sql(
        db.busy_timeout(Duration::from_millis(250)),
        "bound runtime credential database lock wait",
    )?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_SQLITE_VALUE_BYTES);
    let ticks = AtomicUsize::new(0);
    db.progress_handler(
        PROGRESS_INTERVAL,
        Some(move || ticks.fetch_add(1, Ordering::Relaxed) >= MAX_PROGRESS_TICKS),
    );
    sql(
        db.execute_batch(
            "PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;",
        ),
        "restrict runtime credential database connection",
    )?;
    Ok(db)
}

struct CredentialRows<'a> {
    keys: AuthStore,
    counts: CredentialImportCounts,
    imported_oauth: bool,
    models: Option<&'a ModelsConfig>,
    rejected_routes: &'a BTreeSet<String>,
    unlock: Option<&'a sealed::UnlockKey>,
}

impl CredentialRows<'_> {
    fn read(&mut self, path: &Path) -> Result<()> {
        let mut db = read_snapshot(path)?;
        let snapshot = sql(db.transaction(), "begin runtime credential snapshot")?;
        let compatible: bool = sql(
            snapshot.query_row(
                "SELECT EXISTS (
                    SELECT 1 FROM pragma_table_list()
                    WHERE schema = 'main' AND name = 'auth_credentials' AND type = 'table'
                 ) AND (
                    SELECT count(*) FROM pragma_table_xinfo('auth_credentials', 'main')
                    WHERE hidden = 0 AND (
                        (name = 'id' AND type = 'INTEGER' AND pk = 1)
                        OR (name IN ('provider', 'credential_type', 'data', 'salt', 'disabled_cause')
                            AND type = 'TEXT')
                    )
                 ) = 6",
                [],
                |row| row.get(0),
            ),
            "inspect runtime credential schema",
        )?;
        ensure!(compatible, "unsupported runtime credential schema");

        let mut statement = sql(
            snapshot.prepare(
                "SELECT id, provider, credential_type = 'oauth' COLLATE BINARY, salt IS NOT NULL
                 FROM main.auth_credentials NOT INDEXED
                 WHERE disabled_cause IS NULL AND (credential_type COLLATE BINARY) IN ('api_key', 'oauth')
                 ORDER BY id ASC LIMIT ?1",
            ),
            "prepare active credential index query",
        )?;
        let mut payload = sql(
            snapshot.prepare("SELECT data, salt FROM main.auth_credentials WHERE id = ?1"),
            "prepare credential payload query",
        )?;
        let mut rows = sql(
            statement.query([MAX_ROWS as i64 + 1]),
            "query active credentials",
        )?;
        for seen in 0..=MAX_ROWS {
            let Some(row) = sql(rows.next(), "read active credentials")? else {
                break;
            };
            ensure!(seen < MAX_ROWS, "too many active credential rows");
            self.read_row(row, &mut payload)?;
        }
        Ok(())
    }

    fn read_row(
        &mut self,
        row: &rusqlite::Row<'_>,
        payload: &mut rusqlite::Statement<'_>,
    ) -> Result<()> {
        let id = sql(row.get::<_, i64>(0), "read active credential id")?;
        let raw_provider = row.get_ref(1).ok().and_then(|value| value.as_str().ok());
        let is_oauth = sql(row.get::<_, bool>(2), "read active credential type")?;
        let is_sealed = sql(row.get::<_, bool>(3), "read active credential protection")?;
        let provider = raw_provider.unwrap_or("");
        let (destination, unsupported) = oauth::route(provider);
        let target = if is_oauth { destination } else { provider };
        let eligible = !provider.is_empty()
            && provider.len() <= MAX_PROVIDER_BYTES
            && !provider
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control())
            && !self.keys.contains_key(target);
        let rejected =
            self.rejected_routes.contains(provider) || self.rejected_routes.contains(target);
        let overridden = is_oauth
            && self.models.is_some_and(|models| {
                models.providers.contains_key(provider) || models.providers.contains_key(target)
            });
        let reason = if is_oauth && (rejected || overridden) {
            Some("custom_route_overrides_native_oauth")
        } else if is_oauth {
            unsupported
        } else {
            None
        };

        // With explicitly supplied authorization, authenticate every active
        // sealed credential before publication, including ineligible rows.
        // Never read sealed payloads without it or unsealed payloads we won't use.
        let mut saved = None;
        if (is_sealed && self.unlock.is_some())
            || (!is_sealed && eligible && !rejected && reason.is_none())
        {
            let data = sql(
                payload.query_row([id], |row| Ok(read_payload(row, self.unlock, is_sealed))),
                "read active credential payload",
            )??;
            if eligible && !rejected && reason.is_none() {
                match (is_oauth, data) {
                    (false, Some(data)) => saved = api_key(data),
                    (true, data) => match data
                        .ok_or(oauth::INVALID_FORMAT)
                        .and_then(|data| oauth::convert(destination, data))
                    {
                        Ok(credential) => saved = Some(credential),
                        Err(reason) => self.report_unportable(destination, reason),
                    },
                    _ => {}
                }
            }
        }
        if let Some(reason) = reason {
            self.report_unportable(destination, reason);
        }
        let imported = if let Some(credential) = saved {
            self.keys.insert(target.to_owned(), credential);
            self.imported_oauth |= is_oauth;
            true
        } else {
            false
        };
        let count = match (is_sealed, is_oauth, imported) {
            (true, _, true) => &mut self.counts.sealed_imported,
            (true, _, false) => &mut self.counts.sealed_skipped,
            (false, true, true) => &mut self.counts.oauth_imported,
            (false, true, false) => &mut self.counts.oauth_skipped,
            (false, false, true) => &mut self.counts.imported,
            (false, false, false) => &mut self.counts.skipped,
        };
        *count += 1;
        Ok(())
    }

    fn report_unportable(&mut self, route: &'static str, reason: &'static str) {
        *self
            .counts
            .oauth_unportable
            .entry(route)
            .or_default()
            .entry(reason)
            .or_default() += 1;
    }
}

fn read_payload(
    row: &rusqlite::Row<'_>,
    unlock: Option<&sealed::UnlockKey>,
    is_sealed: bool,
) -> Result<Option<serde_json::Map<String, Value>>> {
    use rusqlite::types::ValueRef;
    let data = row.get_ref(0).ok();
    let parse = |data: &[u8]| serde_json::from_slice(data).ok();
    if is_sealed {
        let (Some(ValueRef::Text(data)), Some(ValueRef::Text(salt))) = (data, row.get_ref(1).ok())
        else {
            bail!("invalid sealed credential envelope");
        };
        let plaintext = unlock
            .expect("sealed payload queries require an unlock key")
            .open(data, salt, MAX_DATA_BYTES)?;
        Ok(parse(&plaintext))
    } else {
        Ok(match data {
            Some(ValueRef::Text(data)) if data.len() <= MAX_DATA_BYTES => parse(data),
            _ => None,
        })
    }
}

fn api_key(mut data: serde_json::Map<String, Value>) -> Option<Credential> {
    let Value::String(key) = data.remove("key")? else {
        return None;
    };
    let from_login = data.get("source").and_then(Value::as_str) == Some("login");
    literal_key(&key, from_login).then_some(Credential::ApiKey {
        key: Some(key),
        env: None,
    })
}

fn literal_key(key: &str, from_login: bool) -> bool {
    if key.is_empty()
        || key.len() > MAX_KEY_BYTES
        || key != key.trim()
        || key.starts_with('!')
        || key.contains('$')
        || key.chars().any(char::is_control)
    {
        return false;
    }
    // The runtime also accepts bare environment names. Don't resolve them or
    // freeze their value into the new store. For ambiguous identifier-shaped
    // strings require login provenance, and always exclude conventional
    // upper-case variable names even when entered through login.
    let mut bytes = key.bytes();
    let is_identifier = bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_');
    !is_identifier || (from_login && key.bytes().any(|b| b.is_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn database(path: &Path) -> Connection {
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "CREATE TABLE auth_credentials (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                provider TEXT NOT NULL,
                credential_type TEXT NOT NULL,
                data TEXT NOT NULL,
                salt TEXT,
                disabled_cause TEXT
            );",
        )
        .unwrap();
        db
    }

    fn add(db: &Connection, provider: &str, key: &str) {
        db.execute(
            "INSERT INTO auth_credentials (provider, credential_type, data) VALUES (?1, 'api_key', ?2)",
            rusqlite::params![provider, serde_json::json!({"key": key}).to_string()],
        ).unwrap();
    }

    #[test]
    fn imports_only_eligible_keys_from_a_live_wal_snapshot() {
        let source = tempdir().unwrap();
        let dest = tempdir().unwrap();
        let path = source.path().join("agent.db");
        let mut db = database(&path);
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
             INSERT INTO auth_credentials (provider, credential_type, data, salt, disabled_cause) VALUES
              ('sealed', 'api_key', printf('%.*c', 1100000, 'x'), '', NULL),
              ('disabled', 'api_key', printf('%.*c', 1100000, 'x'), NULL, ''),
              ('oauth', 'oauth', printf('%.*c', 1100000, 'x'), NULL, NULL),
              ('malformed', 'api_key', '{', NULL, NULL),
              ('wrong-shape', 'api_key', '{\"key\":false}', NULL, NULL),
              ('login', 'api_key', '{\"key\":\"gsk_Literal123\",\"source\":\"login\"}', NULL, NULL);",
        ).unwrap();
        add(&db, "helper", "!exit 9");
        add(&db, "bare-env", "lowercase_env");
        add(&db, "template", "prefix-${API_KEY}");
        add(&db, "escape", "sk-$$altered");
        add(&db, "long", &"x".repeat(MAX_DATA_BYTES));
        add(&db, "sample", "sk-first");
        add(&db, "sample", "sk-second");
        let uncommitted = db.transaction().unwrap();
        add(&uncommitted, "uncommitted", "sk-uncommitted");

        assert_eq!(
            import_credentials(&path, dest.path(), None, None).unwrap(),
            CredentialImportCounts {
                imported: 2,
                skipped: 8,
                oauth_skipped: 1,
                sealed_skipped: 1,
                oauth_unportable: BTreeMap::from([(
                    "other",
                    BTreeMap::from([("no_verified_native_oauth_flow", 1)])
                )]),
                ..Default::default()
            },
        );
        let target = dest.path().join(AUTH_FILE);
        let auth: AuthStore = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
        assert_eq!(auth.len(), 2);
        for (id, expected) in [("sample", "sk-first"), ("login", "gsk_Literal123")] {
            assert!(
                matches!(auth.get(id), Some(Credential::ApiKey { key: Some(key), env: None }) if key == expected)
            );
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                target.metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        uncommitted.rollback().unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM auth_credentials", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            13
        );
    }

    #[test]
    fn oauth_import_preserves_account_and_expiry_without_rebinding_a_grant() {
        use base64::Engine as _;
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        use serde_json::json;

        let source = tempdir().unwrap();
        let dest = tempdir().unwrap();
        let path = source.path().join("agent.db");
        let db = database(&path);
        let claims = URL_SAFE_NO_PAD.encode(
            br#"{"iss":"https://auth.openai.com","client_id":"app_EMoamEEZ73f0CkXaXp7hrann","https://api.openai.com/auth":{"chatgpt_account_id":"fixture-account"}}"#,
        );
        let wrong_client = URL_SAFE_NO_PAD.encode(
            br#"{"iss":"https://auth.openai.com","client_id":"other-client","https://api.openai.com/auth":{"chatgpt_account_id":"fixture-account"}}"#,
        );
        let access = format!("header.{claims}.signature");
        let codex =
            json!({"access": access, "refresh": "fixture-renew", "expires": 1780123456789_i64});
        let bad_account = json!({
            "access": access,
            "refresh": "fixture-renew",
            "expires": 1780123456790_i64,
            "accountId": "different-account",
        });
        for (route, data) in [
            (
                "openai-codex",
                json!({"access": format!("header.{wrong_client}.signature"),
                "refresh": "fixture-renew", "expires": 1780123456789_i64}),
            ),
            ("openai-codex", bad_account),
            ("openai-codex-device", codex.clone()),
            ("openai-codex", codex),
            (
                "gitlab-duo",
                json!({"access": "fixture-access", "refresh": "fixture-renew", "expires": 1780123456789_i64}),
            ),
            (
                "github-copilot",
                json!({"access": "fixture-github", "refresh": "fixture-github",
                "expires": 1780123456789_i64, "enterpriseUrl": "company.ghe.com"}),
            ),
            (
                "snowflake",
                json!({"access": "fixture-snowflake", "refresh": "fixture-renew",
                "expires": 1780123456789.5_f64, "enterpriseUrl": "https://org-account.snowflakecomputing.com"}),
            ),
        ] {
            db.execute(
                "INSERT INTO auth_credentials (provider, credential_type, data) VALUES (?1, 'oauth', ?2)",
                rusqlite::params![route, data.to_string()],
            ).unwrap();
        }
        let original = fs::read(&path).unwrap();
        let existing_models = dest.path().join(MODELS_FILE);
        fs::write(&existing_models, b"existing native route configuration").unwrap();
        assert!(import_credentials(&path, dest.path(), None, None).is_err());
        assert!(!dest.path().join(AUTH_FILE).exists());
        assert!(!dest.path().join(IMPORT_MARKER).exists());
        assert_eq!(
            fs::read(&existing_models).unwrap(),
            b"existing native route configuration"
        );
        fs::remove_file(&existing_models).unwrap();

        let counts = import_credentials(&path, dest.path(), None, None).unwrap();
        assert_eq!((counts.oauth_imported, counts.oauth_skipped), (2, 5));
        assert_eq!(
            counts.oauth_unportable,
            BTreeMap::from([
                (
                    "github-copilot",
                    BTreeMap::from([(
                        "enterprise_token_requires_account_bound_inference_exchange",
                        1
                    )])
                ),
                (
                    "gitlab-duo",
                    BTreeMap::from([("legacy_client_and_redirect_not_stored", 1)])
                ),
                (
                    "openai-codex",
                    BTreeMap::from([
                        ("invalid_credential_format", 1),
                        ("unexpected_issuer_or_client_metadata", 1),
                    ])
                ),
            ])
        );
        let auth: AuthStore =
            serde_json::from_slice(&fs::read(dest.path().join(AUTH_FILE)).unwrap()).unwrap();
        assert!(!auth.contains_key("openai-codex-device"));
        let Credential::Oauth {
            access: envelope,
            refresh,
            expires,
        } = &auth["openai-codex"]
        else {
            panic!("expected migrated OAuth");
        };
        assert_eq!(
            serde_json::from_str::<Value>(envelope).unwrap(),
            json!({
                "token": access, "accountId": "fixture-account"
            })
        );
        assert_eq!(
            serde_json::from_str::<Value>(refresh).unwrap(),
            json!({
                "native_auth": 1, "provider": "openai-codex", "refresh": "fixture-renew",
                "extra": {"accountId": "fixture-account"}
            })
        );
        assert_eq!(*expires, 1_780_123_456);
        let Credential::Oauth {
            access: envelope,
            expires,
            ..
        } = &auth["snowflake"]
        else {
            panic!("expected migrated Snowflake OAuth");
        };
        assert_eq!(
            serde_json::from_str::<Value>(envelope).unwrap()["account"],
            "https://org-account.snowflakecomputing.com"
        );
        assert_eq!(*expires, 1_780_123_456);
        assert_eq!(fs::read(&path).unwrap(), original);
    }

    #[test]
    fn sealed_rows_require_the_supplied_key_and_never_partially_publish() {
        use base64::Engine as _;
        use base64::engine::general_purpose::STANDARD;

        let source = tempdir().unwrap();
        let locked_dest = tempdir().unwrap();
        let dest = tempdir().unwrap();
        let path = source.path().join("agent.db");
        let db = database(&path);
        add(&db, "plain", "sk-plain-fixture");
        // Synthetic v1 vectors produced with legacy node:crypto HKDF and GCM.
        db.execute_batch(
            "INSERT INTO auth_credentials (provider, credential_type, data, salt) VALUES
             ('sample', 'api_key',
               '4A3Bu0MP+eZSjtDtWSO2ksA5CjQWxeLycwvoxDh0MOUNEbyCvmdJU2lotQ==',
               'AQEBAQEBAQEBAQEBAQEBAQ=='),
             ('cursor', 'oauth',
               'p0PD0yEJL4CMc6NSTm47BR0meE8Cu5SgkaFXq7sDp4e6R1aXui1DsIN3b4QWkCBfG+el1ATFpyKi7P4Vua2XZXekwFY+3PCYvKJOdkevXXjmXMA3irF9vWrZyHobklI=',
               'AgICAgICAgICAgICAgICAg==');",
        ).unwrap();
        let original = fs::read(&path).unwrap();
        let locked = import_credentials(&path, locked_dest.path(), None, None).unwrap();
        assert_eq!((locked.imported, locked.sealed_skipped), (1, 2));
        let wrong = STANDARD.encode([0x24; 32]);
        let error =
            import_credentials(&path, dest.path(), None, Some(&mut wrong.as_bytes())).unwrap_err();
        assert_eq!(
            error.to_string(),
            "could not authenticate a sealed credential row"
        );
        assert!(fs::read_dir(dest.path()).unwrap().next().is_none());

        let correct = format!("{}\r\n", STANDARD.encode([0x42; 32]));
        db.execute(
            "UPDATE auth_credentials SET data = 'AAAAAAAAAAAAAAAAAAAAAAAA' WHERE provider = 'cursor'",
            [],
        ).unwrap();
        let error = import_credentials(&path, dest.path(), None, Some(&mut correct.as_bytes()))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "could not authenticate a sealed credential row"
        );
        assert!(fs::read_dir(dest.path()).unwrap().next().is_none());
        // Restore the synthetic source before retrying; the failed importer
        // must leave the destination eligible for the correct migration.
        drop(db);
        fs::write(&path, &original).unwrap();
        let counts =
            import_credentials(&path, dest.path(), None, Some(&mut correct.as_bytes())).unwrap();
        assert_eq!(
            counts,
            CredentialImportCounts {
                imported: 1,
                sealed_imported: 2,
                ..Default::default()
            }
        );
        let auth: AuthStore =
            serde_json::from_slice(&fs::read(dest.path().join(AUTH_FILE)).unwrap()).unwrap();
        assert!(
            matches!(&auth["sample"], Credential::ApiKey { key: Some(key), env: None } if key == "sk-sealed-fixture")
        );
        assert!(
            matches!(&auth["cursor"], Credential::Oauth { access, expires: 1_780_123_456, .. }
            if serde_json::from_str::<Value>(access).unwrap()["token"] == "access-fixture")
        );
        assert_eq!(fs::read(&path).unwrap(), original);
    }

    #[test]
    fn existing_auth_is_untouched_and_deletion_does_not_allow_reimport() {
        let source = tempdir().unwrap();
        let dest = tempdir().unwrap();
        let path = source.path().join("agent.db");
        let db = database(&path);
        add(&db, "sample", "sk-fixture");
        let target = dest.path().join(AUTH_FILE);
        fs::write(&target, b"existing native auth").unwrap();
        assert!(import_credentials(&path, dest.path(), None, None).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"existing native auth");

        fs::remove_file(&target).unwrap();
        assert_eq!(
            import_credentials(&path, dest.path(), None, None)
                .unwrap()
                .imported,
            1
        );
        fs::remove_file(&target).unwrap();
        assert!(import_credentials(&path, dest.path(), None, None).is_err());
        assert!(!target.exists());
    }

    #[test]
    fn zero_eligible_keys_still_completes_the_one_shot_import() {
        let source = tempdir().unwrap();
        let dest = tempdir().unwrap();
        let path = source.path().join("agent.db");
        let db = database(&path);
        db.execute(
            "INSERT INTO auth_credentials (provider, credential_type, data)
             VALUES ('sample', 'api_key', '{\"key\":\"OPENAI_API_KEY\",\"source\":\"login\"}')",
            [],
        )
        .unwrap();
        assert_eq!(
            import_credentials(&path, dest.path(), None, None).unwrap(),
            CredentialImportCounts {
                imported: 0,
                skipped: 1,
                ..Default::default()
            },
        );

        let target = dest.path().join(AUTH_FILE);
        let auth: AuthStore = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
        assert!(auth.is_empty());
        fs::remove_file(target).unwrap();
        add(&db, "sample", "sk-later");
        assert!(import_credentials(&path, dest.path(), None, None).is_err());
    }

    #[test]
    fn incompatible_schema_or_excess_rows_cannot_publish_partial_auth() {
        let source = tempdir().unwrap();
        let dest = tempdir().unwrap();
        let path = source.path().join("agent.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE VIEW auth_credentials AS SELECT 1 AS id, 'sample' AS provider,
             'api_key' AS credential_type, '{\"key\":\"sk-fixture\"}' AS data,
             NULL AS salt, NULL AS disabled_cause;",
            )
            .unwrap();
        assert!(import_credentials(&path, dest.path(), None, None).is_err());
        fs::remove_file(&path).unwrap();

        let db = database(&path);
        db.execute(
            "INSERT INTO auth_credentials (provider, credential_type, data)
             WITH RECURSIVE seq(n) AS (SELECT 0 UNION ALL SELECT n + 1 FROM seq WHERE n < ?1)
             SELECT 'sample', 'api_key', '{\"key\":\"sk-fixture\"}' FROM seq",
            [MAX_ROWS as i64],
        )
        .unwrap();
        assert!(import_credentials(&path, dest.path(), None, None).is_err());
        assert!(fs::read_dir(dest.path()).unwrap().next().is_none());
    }
}
