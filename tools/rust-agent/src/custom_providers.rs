use std::collections::HashSet;
use std::fs::OpenOptions;

use anyhow::{Context, Result, bail, ensure};
use engine_ai::types::ThinkingLevelMap;
use engine_cli::config;
use engine_runtime::config::{ModelDefinition, ProviderConfig};
use serde_json::{Map, Value, json};

fn models(value: &Value) -> Result<Vec<&str>> {
    let ids = value
        .as_array()
        .filter(|ids| (1..=128).contains(&ids.len()))
        .context("Invalid model list")?;
    let mut seen = HashSet::new();
    ids.iter()
        .map(|id| {
            let id = id
                .as_str()
                .filter(|id| {
                    !id.is_empty()
                        && id.len() <= 256
                        && !id.chars().any(|c| c.is_control() || c.is_whitespace())
                })
                .context("Invalid model ID")?;
            ensure!(seen.insert(id), "Duplicate model ID");
            Ok(id)
        })
        .collect()
}

const EFFORTS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

struct Capabilities {
    input: Option<Vec<String>>,
    reasoning: Option<bool>,
    levels: Option<ThinkingLevelMap>,
    openai: bool,
}

impl Capabilities {
    fn parse(value: &Value) -> Result<Self> {
        let fields = value.as_object().context("Invalid model capabilities")?;
        ensure!(
            fields
                .keys()
                .all(|key| matches!(key.as_str(), "reasoning" | "input" | "thinking" | "compat")),
            "Unsupported native model capability"
        );
        let input = fields
            .get("input")
            .map(|value| {
                ensure!(
                    *value == json!(["text"]) || *value == json!(["text", "image"]),
                    "Invalid model input modalities"
                );
                Ok::<_, anyhow::Error>(serde_json::from_value(value.clone())?)
            })
            .transpose()?;
        let reasoning = fields
            .get("reasoning")
            .map(|value| value.as_bool().context("Invalid reasoning capability"))
            .transpose()?;
        let mut result = Self {
            input,
            reasoning,
            levels: None,
            openai: false,
        };
        if reasoning != Some(true) {
            ensure!(
                !fields.contains_key("thinking") && !fields.contains_key("compat"),
                "Configure effort only for reasoning models"
            );
            return Ok(result);
        }
        let thinking = value["thinking"]
            .as_object()
            .context("Missing reasoning effort settings")?;
        ensure!(
            thinking.len() == 4 && thinking.get("mode").is_some_and(|mode| mode == "effort"),
            "Invalid reasoning effort settings"
        );
        let efforts = thinking
            .get("efforts")
            .and_then(Value::as_array)
            .context("Missing effort levels")?;
        let mapping = thinking
            .get("effortMap")
            .and_then(Value::as_object)
            .context("Missing effort mapping")?;
        let required = thinking
            .get("requiresEffort")
            .and_then(Value::as_bool)
            .context("Missing effort requirement")?;
        ensure!(
            !efforts.is_empty() && efforts.len() <= EFFORTS.len() && efforts.len() == mapping.len(),
            "Invalid effort level list"
        );
        let mut levels: Map<_, _> = EFFORTS
            .into_iter()
            .map(|level| (level.to_owned(), Value::Null))
            .collect();
        for effort in efforts {
            let effort = effort.as_str().context("Invalid effort level")?;
            let slot = levels.get_mut(effort).context("Unknown effort level")?;
            ensure!(slot.is_null(), "Duplicate effort level");
            let wire = mapping
                .get(effort)
                .and_then(Value::as_str)
                .filter(|wire| {
                    !wire.is_empty() && wire.len() <= 128 && !wire.chars().any(char::is_control)
                })
                .context("Invalid provider effort value")?;
            *slot = json!(wire);
        }
        if let Some(compat) = fields.get("compat") {
            let compat = compat
                .as_object()
                .context("Invalid reasoning compatibility")?;
            ensure!(
                compat.keys().all(|key| matches!(
                    key.as_str(),
                    "thinkingFormat" | "supportsReasoningEffort" | "reasoningDisableMode"
                )),
                "Unsupported reasoning compatibility setting"
            );
            if let Some(format) = compat.get("thinkingFormat") {
                ensure!(
                    format == "openai",
                    "This reasoning format is not supported by the Rust worker"
                );
                result.openai = true;
            }
            if let Some(supported) = compat.get("supportsReasoningEffort") {
                ensure!(
                    result.openai && supported == true,
                    "Invalid effort support override"
                );
            }
        }
        let off = &value["compat"]["reasoningDisableMode"];
        if required {
            ensure!(
                off.is_null(),
                "Off is unavailable when an effort is required"
            );
            levels.insert("off".into(), Value::Null);
        } else if !off.is_null() {
            match off.as_str() {
                Some("omit") => {}
                Some("none-effort") => {
                    levels.insert("off".into(), json!("none"));
                }
                Some("lowest-effort") => {
                    let lowest = EFFORTS
                        .iter()
                        .find_map(|level| levels[*level].as_str())
                        .context("No enabled effort level")?;
                    levels.insert("off".into(), json!(lowest));
                }
                _ => bail!("This reasoning disable mode is not supported by the Rust worker"),
            }
        }
        result.levels = Some(serde_json::from_value(Value::Object(levels))?);
        Ok(result)
    }

    fn apply(&self, model: &mut ModelDefinition) -> Result<()> {
        if let Some(input) = &self.input {
            model.input = Some(input.clone());
        }
        if let Some(reasoning) = self.reasoning {
            model.reasoning = Some(reasoning);
            model.thinking_level_map.clone_from(&self.levels);
            if reasoning && self.openai {
                let compatibility = model
                    .compat
                    .get_or_insert_with(|| json!({}))
                    .as_object_mut()
                    .context("Invalid existing model compatibility")?;
                compatibility.insert("thinkingFormat".into(), json!("openai"));
                compatibility.insert("supportsReasoningEffort".into(), json!(true));
            } else if let Some(compatibility) = model.compat.as_mut().and_then(Value::as_object_mut)
                && compatibility
                    .get("thinkingFormat")
                    .is_some_and(|format| format == "openai")
            {
                compatibility.remove("thinkingFormat");
                compatibility.remove("supportsReasoningEffort");
            }
        }
        Ok(())
    }
}

fn configured(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        && !id.starts_with("acp-")
        && !engine_runtime::catalog::builtin_providers()
            .iter()
            .any(|provider| provider.id.eq_ignore_ascii_case(id))
        && !matches!(
            id,
            "__proto__" | "constructor" | "prototype" | "google-antigravity"
        )
}

fn compatible_provider(definition: &Value, models: Vec<ModelDefinition>) -> Result<ProviderConfig> {
    let name = definition["name"]
        .as_str()
        .context("Invalid provider name")?;
    let endpoint = definition["baseUrl"]
        .as_str()
        .context("Invalid provider URL")?;
    ensure!(
        definition["api"] == "openai-completions" && definition["authHeader"] == true,
        "Unsupported provider connection"
    );
    ensure!(
        !name.trim().is_empty() && name.len() <= 256 && endpoint.len() <= 4096,
        "Invalid provider fields"
    );
    let url = url::Url::parse(endpoint)?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "Invalid provider endpoint"
    );
    Ok(ProviderConfig {
        name: Some(name.trim().to_owned()),
        base_url: Some(url.as_str().trim_end_matches('/').to_owned()),
        api: Some("openai-completions".into()),
        auth_header: Some(true),
        api_key: None,
        headers: None,
        models,
    })
}

pub(crate) fn import_definition(id: &str, mut definition: Value) -> Result<ProviderConfig> {
    ensure!(configured(id), "Provider is reserved");
    let fields = definition
        .as_object_mut()
        .context("Invalid provider definition")?;
    ensure!(
        fields.len() == 6 && fields.get("auth").is_some_and(|auth| auth == "oauth"),
        "Not a desktop-created provider"
    );
    let raw_models = fields
        .remove("models")
        .and_then(|models| match models {
            Value::Array(models) if (1..=128).contains(&models.len()) => Some(models),
            _ => None,
        })
        .context("Invalid model declarations")?;
    let ids: Vec<_> = raw_models.iter().map(|model| model["id"].clone()).collect();
    models(&Value::Array(ids))?;
    let mut definitions = Vec::with_capacity(raw_models.len());
    for raw in raw_models {
        let Value::Object(mut fields) = raw else {
            bail!("Invalid model declaration");
        };
        let id = fields.remove("id").context("Missing model ID")?;
        let mut model = serde_json::from_value(json!({"id":id}))?;
        Capabilities::parse(&Value::Object(fields))?.apply(&mut model)?;
        definitions.push(model);
    }
    compatible_provider(&definition, definitions)
}

pub(crate) fn edit(action: &str, id: &str, request: &Value) -> Result<()> {
    ensure!(configured(id), "Provider is reserved");
    let dir = config::agent_dir()?;
    std::fs::create_dir_all(&dir)?;
    let mut lock_options = OpenOptions::new();
    lock_options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        lock_options.mode(0o600);
    }
    let lock = lock_options.open(dir.join(".shob-provider-config.lock"))?;
    lock.try_lock()
        .context("Another process is editing provider configuration")?;
    match action {
        "add" => {
            let definition = &request["definition"];
            let key = request["key"].as_str().context("Invalid API key")?;
            let ids = models(&definition["models"])?;
            let capabilities = Capabilities::parse(&definition["fields"])?;
            ensure!(
                super::providers::literal_key(key) && key == key.trim(),
                "Invalid API key"
            );
            let mut config = config::load_models_config()?;
            ensure!(
                !config.providers.contains_key(id) && !config::read_auth()?.contains_key(id),
                "Provider ID is already in use"
            );
            let definitions: Vec<_> = ids
                .into_iter()
                .map(|id| {
                    let mut model = serde_json::from_value(json!({"id": id}))?;
                    capabilities.apply(&mut model)?;
                    Ok::<_, anyhow::Error>(model)
                })
                .collect::<Result<_, _>>()?;
            config
                .providers
                .insert(id.to_owned(), compatible_provider(definition, definitions)?);
            embedded::save_api_key(id, key).map_err(anyhow::Error::msg)?;
            if let Err(error) = config::save_models_config(&config) {
                let _ = embedded::disconnect_provider(id);
                return Err(error.into());
            }
        }
        "update" => {
            let ids = models(&request["models"])?;
            let capabilities = Capabilities::parse(&request["fields"])?;
            ensure!(
                capabilities.input.is_some() || capabilities.reasoning.is_some(),
                "No model capabilities to change"
            );
            let mut config = config::load_models_config()?;
            let provider = config
                .providers
                .get_mut(id)
                .filter(|provider| provider.api.as_deref() == Some("openai-completions"))
                .context("Unknown custom provider")?;
            ensure!(
                ids.iter()
                    .all(|id| provider.models.iter().any(|model| model.id == *id)),
                "Unknown custom model"
            );
            for model in &mut provider.models {
                if ids.contains(&model.id.as_str()) {
                    capabilities.apply(model)?;
                }
            }
            config::save_models_config(&config)?;
        }
        "remove" => embedded::remove_custom_provider(id).map_err(anyhow::Error::msg)?,
        _ => anyhow::bail!("Unknown provider operation"),
    }
    Ok(())
}
