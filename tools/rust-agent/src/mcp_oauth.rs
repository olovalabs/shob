mod callback;
mod network;
mod storage;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use oauth2::{TokenResponse as _, basic::BasicTokenType};
use ring::rand::{SecureRandom, SystemRandom};
use rmcp::transport::auth::{
    AuthError, AuthorizationManager, CredentialStore, OAuthClientConfig, OAuthTokenResponse,
    StoredCredentials,
};
use serde_json::{Value, json};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tracing::instrument::WithSubscriber as _;
use url::Url;
use zeroize::Zeroizing;

const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const IO_TIMEOUT: Duration = Duration::from_secs(15);

pub struct OAuth {
    profile: PathBuf,
    current: Option<Login>,
}

struct Login {
    id: String,
    name: String,
    endpoint: Url,
    status: Arc<Mutex<Status>>,
    stop: CancellationToken,
}

enum Status {
    Discovering,
    Browser { url: Url, announced: bool },
    Exchanging,
    Finished { message: &'static str, failed: bool },
}

impl Status {
    fn pending(&self) -> bool {
        !matches!(self, Self::Finished { .. })
    }
}

impl Login {
    fn cancel(&self) {
        let mut status = self.status.lock().unwrap();
        if status.pending() {
            *status = Status::Finished {
                message: "MCP sign-in cancelled.",
                failed: false,
            };
            self.stop.cancel();
        }
    }
}

impl Drop for Login {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[derive(Default)]
struct Registration {
    client_id: Option<String>,
    client_secret: Option<Zeroizing<String>>,
    scopes: Vec<String>,
}

impl Registration {
    fn from_config(config: &Value) -> Result<Self> {
        let Some(options) = config.get("oauth").filter(|v| !v.is_null()) else {
            return Ok(Self::default());
        };
        ensure!(options.is_object(), "Invalid MCP OAuth settings");
        ensure!(
            ["redirectUri", "callbackPort", "callbackPath"]
                .iter()
                .all(|key| options.get(key).is_none_or(Value::is_null)),
            "Managed MCP OAuth requires an ephemeral loopback redirect; remove the fixed callback settings or use an Authorization environment variable"
        );
        let text = |key: &str| -> Result<Option<String>> {
            let Some(value) = options.get(key).filter(|value| !value.is_null()) else {
                return Ok(None);
            };
            let value = value
                .as_str()
                .filter(|value| value.len() <= 4096 && !value.chars().any(char::is_control))
                .context("Invalid MCP OAuth setting")?;
            Ok((!value.is_empty()).then(|| value.to_owned()))
        };
        let client_id = text("clientId")?;
        let client_secret = text("clientSecret")?.map(Zeroizing::new);
        ensure!(
            client_secret.is_none() || client_id.is_some(),
            "MCP OAuth clientSecret requires clientId"
        );
        let scopes: Vec<String> = text("scope")?
            .as_deref()
            .unwrap_or_default()
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect();
        ensure!(
            scopes.len() <= 128
                && scopes.iter().all(|scope| scope
                    .bytes()
                    .all(|b| matches!(b, 0x21 | 0x23..=0x5b | 0x5d..=0x7e))),
            "Invalid MCP OAuth scope"
        );
        Ok(Self {
            client_id,
            client_secret,
            scopes,
        })
    }
}

impl OAuth {
    pub fn new(profile_dir: PathBuf) -> Self {
        Self {
            profile: profile_dir,
            current: None,
        }
    }

    pub fn start(&mut self, name: &str, endpoint: &Url) -> Result<()> {
        self.start_with(name, endpoint, Registration::default())
    }

    pub fn start_configured(&mut self, name: &str, endpoint: &Url, config: &Value) -> Result<()> {
        if config.get("oauth").is_none_or(Value::is_null) {
            return self.start(name, endpoint);
        }
        self.start_with(name, endpoint, Registration::from_config(config)?)
    }

    fn start_with(&mut self, name: &str, endpoint: &Url, registration: Registration) -> Result<()> {
        ensure!(
            !self
                .current
                .as_ref()
                .is_some_and(|login| login.status.lock().unwrap().pending()),
            "Finish or cancel the pending MCP sign-in first"
        );
        let network = network::Network::new(endpoint)?;
        let store = storage::Store::open(&self.profile, endpoint)?;
        let mut nonce = [0u8; 24];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| anyhow!("Unable to start a secure MCP sign-in"))?;
        let status = Arc::new(Mutex::new(Status::Discovering));
        let stop = CancellationToken::new();
        self.current = Some(Login {
            id: URL_SAFE_NO_PAD.encode(nonce),
            name: name.to_owned(),
            endpoint: endpoint.clone(),
            status: status.clone(),
            stop: stop.clone(),
        });
        let endpoint = endpoint.clone();
        tokio::spawn(async move {
            let future = sign_in(network, &endpoint, registration, &store, &status)
                .with_subscriber(tracing::Dispatch::none());
            let outcome = tokio::select! {
                biased;
                () = stop.cancelled() => return,
                result = timeout(LOGIN_TIMEOUT, future) => result.unwrap_or(Err("MCP sign-in timed out.")),
            };
            let mut status = status.lock().unwrap();
            if status.pending() {
                let (message, failed) = match outcome {
                    Ok(()) => (
                        "MCP sign-in saved. Connect the server to use this login.",
                        false,
                    ),
                    Err(message) => (message, true),
                };
                *status = Status::Finished { message, failed };
            }
        });
        Ok(())
    }

    pub fn monitor(&self) -> Vec<Value> {
        let Some(login) = &self.current else {
            return Vec::new();
        };
        let status = login.status.lock().unwrap();
        let (message, failed) = match &*status {
            Status::Discovering => ("Discovering OAuth endpoints…", false),
            Status::Browser { .. } => ("Complete MCP sign-in in your browser.", false),
            Status::Exchanging => ("Saving MCP sign-in…", false),
            Status::Finished { message, failed } => (*message, *failed),
        };
        vec![
            json!({"id":login.id, "name":login.name, "message":message, "failed":failed,
            "finished":!status.pending(), "cancel":status.pending(), "reopen":matches!(*status, Status::Browser { .. })}),
        ]
    }

    pub fn take_browser_url(&self, id: &str) -> Option<Url> {
        let login = self.find(id).ok()?;
        let mut status = login.status.lock().unwrap();
        let Status::Browser {
            url,
            announced: false,
        } = &*status
        else {
            return None;
        };
        let url = url.clone();
        *status = Status::Browser {
            url: url.clone(),
            announced: true,
        };
        Some(url)
    }

    pub fn reopen(&self, id: &str) -> Result<Url> {
        let mut status = self.find(id)?.status.lock().unwrap();
        let Status::Browser { url, announced } = &mut *status else {
            bail!("The authorization page is no longer available")
        };
        *announced = true;
        Ok(url.clone())
    }

    pub fn cancel(&mut self, id: &str) -> Result<()> {
        let login = self.find(id)?;
        ensure!(
            login.status.lock().unwrap().pending(),
            "This sign-in is no longer pending"
        );
        login.cancel();
        Ok(())
    }

    pub fn cancel_server(&mut self, name: &str) {
        if let Some(login) = &self.current
            && login.name == name
        {
            login.cancel();
        }
    }

    fn find(&self, id: &str) -> Result<&Login> {
        self.current
            .as_ref()
            .filter(|login| login.id == id)
            .context("This sign-in is no longer pending")
    }

    pub fn signed_in(&self, endpoint: &Url) -> bool {
        network::validate_endpoint(endpoint).is_ok()
            && storage::Store::find(&self.profile, endpoint)
                .ok()
                .flatten()
                .is_some_and(|store| store.load().is_ok_and(|record| record.is_some()))
    }

    pub fn logout(&mut self, name: &str, endpoint: &Url) -> Result<()> {
        network::validate_endpoint(endpoint)?;
        if let Some(login) = &self.current
            && (login.name == name || login.endpoint == *endpoint)
        {
            login.cancel();
        }
        if let Some(store) = storage::Store::find(&self.profile, endpoint)? {
            let _guard = store.lock()?;
            store.clear()?;
        }
        Ok(())
    }

    pub async fn authorization(
        &self,
        endpoint: &Url,
        cancel: &CancellationToken,
    ) -> Result<Option<Zeroizing<String>>> {
        network::validate_endpoint(endpoint)?;
        let Some(store) = storage::Store::find(&self.profile, endpoint)? else {
            return Ok(None);
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => bail!("MCP authorization cancelled"),
            result = timeout(IO_TIMEOUT, access(endpoint, store).with_subscriber(tracing::Dispatch::none())) =>
                result.context("MCP authorization timed out")?,
        }
    }
}

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Option<StoredCredentials>>>);

#[async_trait::async_trait]
impl CredentialStore for Capture {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        Ok(self.0.lock().unwrap().clone())
    }
    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        if !credentials.token_response.as_ref().is_some_and(valid_token) {
            return Err(AuthError::CredentialStoreError(
                "Expected a Bearer access token".into(),
            ));
        }
        *self.0.lock().unwrap() = Some(credentials);
        Ok(())
    }
    async fn clear(&self) -> Result<(), AuthError> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

fn valid_token(token: &OAuthTokenResponse) -> bool {
    if *token.token_type() != BasicTokenType::Bearer {
        return false;
    }
    valid_bearer(token.access_token().secret())
}

fn valid_bearer(access: &str) -> bool {
    let data = access.trim_end_matches('=');
    !data.is_empty()
        && access.len() <= 8185
        && data
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~+/".contains(&b))
}

async fn sign_in(
    network: network::Network,
    endpoint: &Url,
    registration: Registration,
    store: &storage::Store,
    status: &Mutex<Status>,
) -> Result<(), &'static str> {
    let listener = callback::Listener::bind()
        .await
        .map_err(|_| "Can't open the local MCP callback listener.")?;
    let redirect = listener.redirect().as_str();
    let network = Arc::new(network);
    let discovery =
        AuthorizationManager::new_with_oauth_http_client(endpoint.clone(), network.clone())
            .await
            .map_err(|_| "Invalid MCP OAuth endpoint.")?;
    let resolved = discovery
        .resolve_metadata()
        .await
        .map_err(|_| "MCP OAuth discovery failed or its metadata was unsafe.")?;
    if !resolved.source.is_discovered() {
        return Err("This MCP endpoint did not publish OAuth metadata.");
    }
    let metadata = resolved.metadata;
    network
        .validate_metadata(&metadata)
        .await
        .map_err(|_| "MCP OAuth metadata names an unsafe issuer or endpoint.")?;
    let mut discovery = discovery;
    discovery.set_metadata(metadata.clone());
    let scopes = if registration.scopes.is_empty() {
        discovery.select_initial_scopes(&[]).await
    } else {
        registration.scopes
    };
    // Start with the exact configured resource; discovery can accept parent-path metadata,
    // but a grant and its refresh must both name the same approved resource URI.
    let mut manager =
        AuthorizationManager::new_with_oauth_http_client(endpoint.clone(), network.clone())
            .await
            .map_err(|_| "Invalid MCP OAuth endpoint.")?;
    let capture = Capture::default();
    manager.set_credential_store(capture.clone());
    manager.set_metadata(metadata.clone());
    let scope_refs = scopes.iter().map(String::as_str).collect::<Vec<_>>();
    let client = if let Some(id) = registration.client_id {
        let mut client = OAuthClientConfig::new(id, redirect);
        client.client_secret = registration.client_secret.map(|secret| secret.to_string());
        client.scopes = scopes.clone();
        manager
            .configure_client(client.clone())
            .map_err(|_| "The registered MCP OAuth client is not compatible with this issuer.")?;
        client
    } else {
        if metadata.registration_endpoint.is_none() {
            return Err(
                "This OAuth issuer requires a pre-registered client. Configure oauth.clientId or use an Authorization environment variable.",
            );
        }
        manager.register_client("Shob", redirect, &scope_refs).await.map_err(|_| "MCP OAuth dynamic registration failed. The issuer may require a pre-registered client.")?
    };
    let authorize = manager
        .get_authorization_url(&scope_refs)
        .await
        .map_err(|_| "This issuer does not support MCP authorization code with S256 PKCE.")?;
    let authorize = Url::parse(&authorize).map_err(|_| "Invalid MCP authorization page.")?;
    let expected =
        callback::authorization_state(&authorize).map_err(|_| "Invalid MCP authorization page.")?;
    {
        let mut status = status.lock().unwrap();
        if !status.pending() {
            return Ok(());
        }
        *status = Status::Browser {
            url: authorize,
            announced: false,
        };
    }
    let code = listener.receive(&expected).await?;
    {
        let mut status = status.lock().unwrap();
        if !status.pending() {
            return Ok(());
        }
        *status = Status::Exchanging;
    }
    manager
        .exchange_code_for_token_with_issuer(
            code.code.secret(),
            expected.secret(),
            code.issuer.as_deref(),
        )
        .await
        .map_err(|_| "The MCP OAuth issuer rejected the callback or token exchange.")?;
    let credentials = capture
        .0
        .lock()
        .unwrap()
        .take()
        .ok_or("The MCP OAuth issuer did not return usable credentials.")?;
    let mut status = status.lock().unwrap();
    if !status.pending() {
        return Ok(());
    }
    let _guard = store
        .lock()
        .map_err(|_| "MCP OAuth credentials are busy or inaccessible.")?;
    store
        .save(&storage::Record {
            endpoint: endpoint.clone(),
            metadata,
            credentials,
            client_secret: client.client_secret.map(Zeroizing::new),
        })
        .map_err(|_| "Could not securely save MCP OAuth credentials.")?;
    *status = Status::Finished {
        message: "MCP sign-in saved. Connect the server to use this login.",
        failed: false,
    };
    Ok(())
}

async fn access(endpoint: &Url, store: storage::Store) -> Result<Option<Zeroizing<String>>> {
    // Serializes rotation, sign-in saves and logout across workers using this profile.
    let _guard = store.lock()?;
    let Some(mut record) = store.load()? else {
        return Ok(None);
    };
    let network = network::Network::new(endpoint)?;
    // Use the original token endpoint, never rediscovered metadata, when sending a stored refresh token.
    network.check_metadata(&record.metadata)?;
    let mut manager =
        AuthorizationManager::new_with_oauth_http_client(endpoint.clone(), Arc::new(network))
            .await
            .map_err(|_| anyhow!("Invalid MCP OAuth endpoint"))?;
    manager.set_metadata(record.metadata.clone());
    // Refresh has no redirect_uri. Never retain or reuse a closed callback address.
    let mut client = OAuthClientConfig::new(&record.credentials.client_id, "http://127.0.0.1/");
    client.client_secret = record.client_secret.as_deref().cloned();
    manager
        .configure_client(client)
        .map_err(|_| anyhow!("Invalid saved MCP OAuth client"))?;
    let before = record.credentials.token_received_at;
    let capture = Capture(Arc::new(Mutex::new(Some(record.credentials))));
    manager.set_credential_store(capture.clone());
    let token = match manager.get_access_token().await {
        Ok(token) => Zeroizing::new(token),
        Err(AuthError::AuthorizationRequired) => {
            store.clear()?;
            return Ok(None);
        }
        Err(_) => bail!("MCP OAuth refresh failed"),
    };
    let credentials = capture
        .0
        .lock()
        .unwrap()
        .take()
        .context("Missing MCP OAuth credentials")?;
    if credentials.token_received_at != before {
        record.credentials = credentials;
        store.save(&record)?;
    }
    ensure!(valid_bearer(&token), "Invalid MCP OAuth access token");
    let mut authorization = Zeroizing::new(String::with_capacity(7 + token.len()));
    authorization.push_str("Bearer ");
    authorization.push_str(&token);
    Ok(Some(authorization))
}
