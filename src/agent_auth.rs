//! Provider discovery and authentication via the bundled Pi SDK.

mod client;
mod config;

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use serde::{Deserialize, Serialize};

pub use client::{Login, LoginEvent};
pub(crate) use config::prepare_pi_config;
pub use config::remove_custom_provider;
pub(crate) use config::{
    CompatibleCapabilities, EFFORT_LEVELS, add_openai_compatible_provider,
    update_compatible_capabilities,
};

const ID_TAKEN: &str = "Provider ID already exists. Choose a unique ID.";

#[derive(Clone, Debug, Deserialize)]
pub struct Provider {
    pub id: String,
    pub name: Option<String>,
    pub custom: bool,
    pub ready: bool,
    pub source: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum ModelBackend {
    Embedded,
    Shob,
    Acp,
}

impl<'de> Deserialize<'de> for ModelBackend {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Preserve the workspace wire names; both non-ACP variants now use Pi.
        let name = String::deserialize(deserializer)?;
        Ok(match name.as_str() {
            "Shob" | "Omp" => Self::Shob,
            "Acp" => Self::Acp,
            _ => Self::Embedded,
        })
    }
}

fn pi_provider(id: &str) -> &str {
    match id {
        "azure-openai-responses" => "azure",
        "opencode-zen" => "opencode",
        "openai-codex-device" => "openai-codex",
        _ => id,
    }
}

pub(crate) fn restore_efforts(efforts: &HashMap<String, String>) -> HashMap<String, String> {
    let mut restored = HashMap::with_capacity(efforts.len());
    for (selector, level) in efforts {
        let parts = selector.split_once('/');
        let level = if level == "auto"
            && parts.is_none_or(|(provider, _)| crate::acp_agents::by_id(provider).is_none())
        {
            "inherit"
        } else {
            level.as_str()
        };
        if let Some((provider, model)) = parts
            && provider != pi_provider(provider)
        {
            restored
                .entry(format!("{}/{model}", pi_provider(provider)))
                .or_insert_with(|| level.to_owned());
        } else {
            restored.insert(selector.clone(), level.to_owned());
        }
    }
    restored
}

fn deserialize_provider<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let provider = String::deserialize(d)?;
    let canonical = pi_provider(&provider);
    if canonical == provider {
        Ok(provider)
    } else {
        Ok(canonical.to_owned())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AgentModel {
    #[serde(deserialize_with = "deserialize_provider")]
    pub provider: String,
    pub id: String,
    pub backend: ModelBackend,
}

impl AgentModel {
    pub(crate) fn is_acp(&self) -> bool {
        self.backend == ModelBackend::Acp
    }

    pub(crate) fn display_id(&self) -> &str {
        if self.is_acp() && self.id.is_empty() {
            "Use agent default"
        } else {
            &self.id
        }
    }

    pub(crate) fn same_selector(&self, other: &Self) -> bool {
        self.provider == other.provider && self.id == other.id && self.is_acp() == other.is_acp()
    }

    pub fn supports_reasoning_effort(&self) -> bool {
        self.with_levels(|levels| levels.iter().any(|level| level != "off"))
    }

    pub fn thinking_levels(&self) -> Arc<[String]> {
        self.with_levels(Arc::clone)
    }

    fn with_levels<T>(&self, f: impl FnOnce(&Arc<[String]>) -> T) -> T {
        static EMPTY: LazyLock<Arc<[String]>> = LazyLock::new(Arc::default);
        METADATA.with_borrow(|metadata| {
            f(metadata
                .get(&self.provider)
                .filter(|_| !self.is_acp())
                .and_then(|provider| provider.levels.get(&self.id))
                .unwrap_or(&EMPTY))
        })
    }
}

#[derive(Clone, Copy, Default, Deserialize)]
pub struct AuthMethods {
    pub oauth: bool,
    pub api_key: bool,
}

#[derive(Deserialize)]
struct CatalogModel {
    id: String,
    levels: Vec<String>,
}

#[derive(Deserialize)]
struct CatalogRow {
    provider: Provider,
    methods: AuthMethods,
    models: Vec<CatalogModel>,
}

#[derive(Default)]
struct ProviderMetadata {
    custom: bool,
    methods: AuthMethods,
    levels: HashMap<String, Arc<[String]>>,
}

// Persisted model selectors have no capabilities. Publish only the snapshot accepted by the UI.
thread_local! {
    static METADATA: RefCell<HashMap<String, ProviderMetadata>> = RefCell::default();
}

#[derive(Default)]
pub(crate) struct Catalog {
    pub providers: Vec<Provider>,
    pub models: Vec<AgentModel>,
    metadata: HashMap<String, ProviderMetadata>,
}

impl Catalog {
    // The native RPC result describes availability in one live project. It never
    // supplies global provider authentication methods or capability metadata.
    pub(crate) fn from_pi_availability(models: &[serde_json::Value]) -> Option<Self> {
        if models.is_empty() || models.len() > 4096 {
            return None;
        }
        let mut catalog = Self::default();
        let mut providers = std::collections::BTreeSet::new();
        let mut selectors = std::collections::HashSet::new();
        for model in models {
            let provider = model["provider"].as_str()?;
            let id = model["id"].as_str()?;
            if provider.is_empty()
                || provider.contains('/')
                || id.is_empty()
                || provider.len() + id.len() > 511
                || provider.chars().chain(id.chars()).any(char::is_control)
            {
                return None;
            }
            if crate::acp_agents::by_id(provider).is_some() || !selectors.insert((provider, id)) {
                continue;
            }
            providers.insert(provider);
            catalog.models.push(AgentModel {
                provider: provider.to_owned(),
                id: id.to_owned(),
                backend: ModelBackend::Embedded,
            });
        }
        if catalog.models.is_empty() {
            return None;
        }
        catalog.providers = providers
            .into_iter()
            .map(|id| Provider {
                id: id.to_owned(),
                name: None,
                custom: false,
                ready: true,
                source: None,
            })
            .collect();
        Some(catalog)
    }

    pub fn publish(&mut self) {
        METADATA.set(std::mem::take(&mut self.metadata));
    }

    #[cfg(test)]
    pub fn set_auth_methods(&mut self, provider: &str, methods: AuthMethods) {
        self.metadata.entry(provider.into()).or_default().methods = methods;
    }

    #[cfg(test)]
    pub fn set_levels(&mut self, model: &AgentModel, levels: &[&str]) {
        self.metadata
            .entry(model.provider.clone())
            .or_default()
            .levels
            .insert(
                model.id.clone(),
                levels.iter().map(|s| s.to_string()).collect(),
            );
    }
}

pub(crate) fn catalog() -> Result<Catalog, String> {
    let rows = client::Request::new("catalog", "").run()?;
    let mut providers = Vec::with_capacity(rows.len());
    let mut models = Vec::with_capacity(rows.iter().map(|row| row.models.len()).sum());
    let mut metadata = HashMap::with_capacity(rows.len());
    for row in rows {
        let mut levels = HashMap::new();
        for model in row.models {
            if model.levels.len() > 1 {
                levels.insert(model.id.clone(), model.levels.into());
            }
            models.push(AgentModel {
                provider: row.provider.id.clone(),
                id: model.id,
                backend: ModelBackend::Embedded,
            });
        }
        metadata.insert(
            row.provider.id.clone(),
            ProviderMetadata {
                custom: row.provider.custom,
                methods: row.methods,
                levels,
            },
        );
        providers.push(row.provider);
    }
    Ok(Catalog {
        providers,
        models,
        metadata,
    })
}

pub fn auth_methods(provider: &str) -> AuthMethods {
    METADATA.with_borrow(|data| data.get(provider).map(|p| p.methods).unwrap_or_default())
}

pub fn is_custom_provider(provider: &str) -> bool {
    METADATA.with_borrow(|data| data.get(provider).is_some_and(|p| p.custom))
}

fn validate_key(key: &str) -> Result<(), String> {
    if key.trim().is_empty() || key.len() > 4096 || key.contains(['\r', '\n', '\0']) {
        return Err("Enter a nonempty API key on one line (up to 4096 characters).".into());
    }
    Ok(())
}

pub fn disconnect_provider(provider: &str) -> Result<(), String> {
    client::Request::new("logout", provider).run().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_model_and_thinking_selectors_stay_paired() {
        let model: AgentModel = serde_json::from_str(
            r#"{"provider":"opencode-zen","id":"vendor/model","backend":"Shob"}"#,
        )
        .unwrap();
        assert_eq!(model.provider, "opencode");
        let mut old = HashMap::from([("opencode-zen/vendor/model".into(), "high".into())]);
        assert_eq!(restore_efforts(&old)["opencode/vendor/model"], "high");
        old.insert("opencode/vendor/model".into(), "low".into());
        assert_eq!(restore_efforts(&old)["opencode/vendor/model"], "low");
        old.insert("google/model".into(), "auto".into());
        old.insert("acp-opencode/model".into(), "auto".into());
        let restored = restore_efforts(&old);
        assert_eq!(restored["google/model"], "inherit");
        assert_eq!(restored["acp-opencode/model"], "auto");
    }
}

#[cfg(test)]
mod availability_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn live_model_availability_is_deduplicated_and_is_not_auth_metadata() {
        let catalog = Catalog::from_pi_availability(&[
            json!({"provider":"custom-api","id":"path/model","apiKey":"ignored"}),
            json!({"provider":"custom-api","id":"path/model"}),
            json!({"provider":"custom-api","id":"model-2"}),
        ])
        .unwrap();
        assert_eq!(catalog.providers.len(), 1);
        assert_eq!(catalog.models.len(), 2);
        assert_eq!(catalog.models[0].id, "path/model");
        assert!(catalog.metadata.is_empty());
        assert!(Catalog::from_pi_availability(&[]).is_none());
        assert!(Catalog::from_pi_availability(&[json!({"provider":"a/b","id":"c"})]).is_none());
    }
}
