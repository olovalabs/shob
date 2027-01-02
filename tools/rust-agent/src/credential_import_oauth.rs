use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use engine_cli::config::Credential;
use serde_json::{Map, Value, json};

pub(super) const INVALID_FORMAT: &str = "invalid_credential_format";
const NEVER_EXPIRES_MS: f64 = 8_640_000_000_000_000.0;

/// This allowlist compares the legacy catalog/registry OAuth flow with the
/// pinned Rust engine's cli/native_auth and inference routes. A provider name
/// alone does not establish equivalence for configurable or custom issuers.
/// The labels and reasons are fixed so no values from the database are logged.
pub(super) fn route(provider: &str) -> (&'static str, Option<&'static str>) {
    match provider {
        "openai-codex" | "openai-codex-device" => ("openai-codex", None),
        "anthropic" | "anthropic-long-lived" => ("anthropic", None),
        "cursor" => ("cursor", None),
        "devin" => ("devin", None),
        "github-copilot" => ("github-copilot", None),
        "gitlab-duo-agent" => ("gitlab-duo-agent", None),
        "kilo" => ("kilo", None),
        "muse-code" => ("muse-code", None),
        "openrouter" => ("openrouter", None),
        "snowflake" => ("snowflake", None),
        "xai-oauth" => ("xai-oauth", None),
        "gitlab-duo" => ("gitlab-duo", Some("legacy_client_and_redirect_not_stored")),
        "stencil" => ("stencil", Some("legacy_issuer_and_client_not_stored")),
        "kimi-code" => (
            "kimi-code",
            Some("legacy_issuer_and_device_binding_not_stored"),
        ),
        "kimi-code-global" => ("kimi-code-global", Some("no_native_global_issuer")),
        "google-gemini-cli" => ("google-gemini-cli", Some("legacy_client_not_verified")),
        "google-antigravity" => (
            "google-antigravity",
            Some("native_login_requires_separate_client_and_store"),
        ),
        "google-ai-ultra" => (
            "google-ai-ultra",
            Some("dpop_bound_grant_requires_native_proof_support"),
        ),
        "antigravity-cli" => (
            "antigravity-cli",
            Some("legacy_sign_in_uses_external_client_store"),
        ),
        "devin-cli" => (
            "devin-cli",
            Some("legacy_sign_in_imports_an_external_seat_key"),
        ),
        "devin-windsurf" => (
            "devin-windsurf",
            Some("legacy_session_envelope_differs_from_native_seat_token"),
        ),
        "zai" | "zai-coding-plan" => (
            "zai",
            Some("legacy_business_token_differs_from_native_project_key"),
        ),
        "mistral" => ("mistral", Some("vibe_sign_in_stores_an_api_key_not_oauth")),
        "perplexity" => (
            "perplexity",
            Some("legacy_browser_session_not_supported_by_native_oauth"),
        ),
        "kiro" => ("kiro", Some("no_compatible_native_refresh_flow")),
        _ => ("other", Some("no_verified_native_oauth_flow")),
    }
}

// Native renewal unpacks a provider-tagged refresh record. Inference only
// receives the separate access field (never the refresh token or other secrets).
pub(super) fn convert(
    provider: &str,
    mut data: Map<String, Value>,
) -> Result<Credential, &'static str> {
    if data.contains_key("type") || data.contains_key("native_auth") {
        return Err(INVALID_FORMAT);
    }
    if data.contains_key("dpopKey") || data.contains_key("dpopNonce") {
        return Err("dpop_bound_grant_requires_native_proof_support");
    }
    let expires = data
        .remove("expires")
        .and_then(|value| value.as_f64())
        .ok_or(INVALID_FORMAT)?;
    let expires = match expires {
        NEVER_EXPIRES_MS if matches!(provider, "openrouter" | "muse-code") => 0,
        ms if (1000.0..NEVER_EXPIRES_MS).contains(&ms) => (ms / 1000.0).floor() as i64,
        _ => return Err(INVALID_FORMAT),
    };
    let Some(Value::String(mut access)) = data.remove("access") else {
        return Err(INVALID_FORMAT);
    };
    let Some(Value::String(mut refresh)) = data.remove("refresh") else {
        return Err(INVALID_FORMAT);
    };
    if (provider != "muse-code" && !plain_token(&access))
        || (!refresh.is_empty() && !plain_token(&refresh))
    {
        return Err(INVALID_FORMAT);
    }
    // Neither these fixed flows nor the dynamic Snowflake flow using its
    // account origin store an arbitrary alternate OAuth client/issuer here.
    if [
        "clientId",
        "clientSecret",
        "issuer",
        "tokenEndpoint",
        "oauthHost",
    ]
    .iter()
    .any(|key| data.contains_key(*key))
    {
        return Err("unexpected_issuer_or_client_metadata");
    }

    let mut extra = Map::new();
    let structured = match provider {
        // Browser and device use app_EMoamEEZ73f0CkXaXp7hrann with auth.openai.com.
        "openai-codex" => {
            let claims = jwt_claims(&access).ok_or(INVALID_FORMAT)?;
            // Claims are only a source-format consistency check, never proof
            // of token authenticity. The provider verifies the token as usual.
            if [
                ("iss", "https://auth.openai.com"),
                ("client_id", "app_EMoamEEZ73f0CkXaXp7hrann"),
            ]
            .into_iter()
            .any(|(field, expected)| {
                claims
                    .get(field)
                    .is_some_and(|v| v.as_str() != Some(expected))
            }) {
                return Err("unexpected_issuer_or_client_metadata");
            }
            let claimed = claims
                .pointer("/https:~1~1api.openai.com~1auth/chatgpt_account_id")
                .and_then(Value::as_str);
            let recorded = data.get("accountId").and_then(Value::as_str);
            let account = match (claimed, recorded) {
                (Some(claimed), Some(recorded)) if claimed != recorded => {
                    return Err(INVALID_FORMAT);
                }
                _ => claimed
                    .or(recorded)
                    .filter(|id| plain_token(id))
                    .ok_or(INVALID_FORMAT)?,
            };
            extra.insert("accountId".into(), json!(account));
            true
        }
        // Issued under Claude's same public client and inference token format.
        // Renewable legacy grants use platform.claude.com and a different
        // renewal request; native still uses api.anthropic.com without scopes.
        "anthropic" => {
            if !refresh.is_empty() {
                return Err("legacy_refresh_endpoint_and_scopes_differ");
            }
            if !access.starts_with("sk-ant-oat01-") {
                return Err(INVALID_FORMAT);
            }
            false
        }
        // Cursor: api2.cursor.sh, client KbZUR41cY7W6zRSdpSUJ7I7mLYBKOCmB.
        "cursor" => true,
        // Both implementations exchange on gitlab.com under the same VS Code
        // client and redirect. The separately configurable Duo flow is excluded.
        "gitlab-duo-agent" => false,
        // Both use auth.x.ai OIDC discovery and the same Grok CLI device client.
        "xai-oauth" => false,
        // Both accept GitHub's public OpenCode/Copilot CLI app tokens. Raw
        // access selects native inference's public exchange path. Its envelope
        // instead expects an already-exchanged bearer; that cannot be done
        // offline for a GitHub Enterprise origin.
        "github-copilot" => {
            if data
                .get("enterpriseUrl")
                .is_some_and(|host| host.as_str() != Some("github.com"))
            {
                return Err("enterprise_token_requires_account_bound_inference_exchange");
            }
            if access != refresh {
                return Err(INVALID_FORMAT);
            }
            false
        }
        // Both use LOCAL_APPLICATION on the saved Snowflake account origin.
        "snowflake" => {
            let account = data
                .get("enterpriseUrl")
                .and_then(Value::as_str)
                .and_then(snowflake_origin)
                .ok_or("snowflake_account_origin_unverified")?;
            extra.insert("enterpriseUrl".into(), json!(account));
            extra.insert("apiEndpoint".into(), json!(account));
            extra.insert("account".into(), json!(account));
            true
        }
        // Both public Devin CLI code exchanges have no client id and issue
        // the same non-renewable seat token. Windsurf rows alias this provider
        // in the legacy DB, so require the original route metadata explicitly.
        "devin" => {
            if data.get("apiEndpoint").and_then(Value::as_str) != Some("https://api.devin.ai")
                || data.get("enterpriseUrl").and_then(Value::as_str) != Some("https://app.devin.ai")
                || refresh != access
            {
                return Err("legacy_devin_issuer_or_seat_format_not_verified");
            }
            refresh.clear();
            extra.insert("apiEndpoint".into(), json!("https://api.devin.ai"));
            extra.insert("enterpriseUrl".into(), json!("https://app.devin.ai"));
            true
        }
        // Same api.kilo.ai device flow, without an OAuth client registration.
        "kilo" => false,
        // Same auth.meta.com device identity and mint endpoint. Only carry the
        // minted key; native inference does not need the legacy account token.
        "muse-code" => {
            let mut legacy: Map<String, Value> =
                serde_json::from_str(&access).map_err(|_| INVALID_FORMAT)?;
            let Some(Value::String(key)) = legacy.remove("apiKey") else {
                return Err(INVALID_FORMAT);
            };
            if !plain_token(&key)
                || !legacy
                    .get("oauthAccessToken")
                    .and_then(Value::as_str)
                    .is_some_and(plain_token)
            {
                return Err(INVALID_FORMAT);
            }
            access = key;
            refresh.clear();
            false
        }
        // Older rows from the same OpenRouter PKCE key exchange may be tagged
        // OAuth even though the returned credential is an ordinary API key.
        "openrouter" if expires == 0 && refresh.is_empty() && access.starts_with("sk-or-") => {
            return Ok(Credential::ApiKey {
                key: Some(access),
                env: None,
            });
        }
        _ => return Err(INVALID_FORMAT),
    };
    if (refresh.is_empty()
        && matches!(
            provider,
            "openai-codex" | "cursor" | "github-copilot" | "gitlab-duo-agent" | "xai-oauth"
        ))
        || (!refresh.is_empty() && provider == "kilo")
    {
        return Err(INVALID_FORMAT);
    }
    // Preserve only metadata understood by the pinned native engine. None
    // of the source-controlled URL fields are passed through unvalidated.
    for field in ["email", "orgId", "accountId"] {
        if !extra.contains_key(field) {
            if let Some(value) = data
                .remove(field)
                .filter(|v| v.as_str().is_some_and(plain_token))
            {
                extra.insert(field.to_owned(), value);
            }
        }
    }
    let access = if structured {
        let mut envelope = extra.clone();
        envelope.insert("token".into(), Value::String(access));
        Value::Object(envelope).to_string()
    } else {
        access
    };
    // A nonempty top-level refresh field creates a native refresh lease.
    // Don't create one for a grant that must remain usable until actual expiry.
    let refresh = if refresh.is_empty() {
        refresh
    } else {
        json!({"native_auth": 1, "provider": provider, "refresh": refresh, "extra": extra})
            .to_string()
    };
    Ok(Credential::Oauth {
        access,
        refresh,
        expires,
    })
}

fn plain_token(token: &str) -> bool {
    !token.is_empty()
        && !matches!(token, "__remote__" | "__broker__")
        && !token.starts_with(['{', '[', '"', '!'])
        && !token
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
}

fn jwt_claims(token: &str) -> Option<Value> {
    let mut parts = token.split('.');
    let _header = parts.next()?;
    let claims = parts.next()?;
    parts.next().filter(|part| !part.is_empty())?;
    if parts.next().is_some() {
        return None;
    }
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims).ok()?).ok()
}

fn snowflake_origin(value: &str) -> Option<String> {
    let origin = url::Url::parse(value).ok()?;
    let host = origin.host_str()?;
    if origin.scheme() != "https"
        || !host.ends_with(".snowflakecomputing.com")
        || host.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        || origin.port().is_some()
        || !origin.username().is_empty()
        || origin.password().is_some()
        || origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
    {
        return None;
    }
    let normalized = origin.origin().ascii_serialization();
    (normalized == value).then_some(normalized)
}
