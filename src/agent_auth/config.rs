use std::collections::HashSet;

use serde_json::{Map, Value, json};

use super::{ID_TAKEN, client::Request, omp_provider, validate_key};

pub(crate) const EFFORT_LEVELS: [&str; 7] =
    ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

#[derive(Default)]
pub(crate) struct CompatibleCapabilities {
    pub reasoning: Option<bool>,
    pub images: Option<bool>,
    pub enabled: [bool; 7],
    pub values: [String; 7],
    pub format: String,
}

impl CompatibleCapabilities {
    fn fields(&self) -> Result<Value, String> {
        let mut fields = json!({});
        if let Some(images) = self.images {
            fields["input"] = if images {
                json!(["text", "image"])
            } else {
                json!(["text"])
            };
        }
        if let Some(reasoning) = self.reasoning {
            fields["reasoning"] = reasoning.into();
        }
        if self.reasoning != Some(true) {
            return Ok(fields);
        }
        // OMP models Off separately from the positive effort ladder and maps
        // the latter to wire values via thinking.effortMap.
        let mut efforts = Vec::new();
        let mut mapping = Map::new();
        for (i, level) in EFFORT_LEVELS.iter().enumerate().skip(1) {
            if !self.enabled[i] {
                continue;
            }
            let value = self.values[i].trim();
            if value.is_empty() || value.len() > 128 || value.chars().any(char::is_control) {
                return Err(format!(
                    "Enter a provider API value for {level} (up to 128 characters)."
                ));
            }
            efforts.push(*level);
            mapping.insert((*level).into(), value.into());
        }
        if efforts.is_empty() {
            return Err("Enable at least one reasoning level above Off.".into());
        }
        fields["thinking"] = json!({
            "mode": "effort",
            "efforts": efforts,
            "effortMap": mapping,
            "requiresEffort": !self.enabled[0],
        });
        let mut compat = json!({});
        if self.enabled[0] {
            let mode = match self.values[0].trim() {
                "" => None,
                "none" => Some("none-effort"),
                mode @ ("omit" | "lowest-effort" | "none-effort" | "openrouter-enabled-false"
                | "cline-enabled-false" | "venice-disable-thinking" | "zai-thinking-disabled"
                | "qwen-enable-thinking-false" | "qwen-template-false" | "chat-template-thinking-false") => Some(mode),
                _ => return Err("Use an OMP reasoning disable mode (such as omit or none-effort), or leave Off blank.".into()),
            };
            if let Some(mode) = mode {
                compat["reasoningDisableMode"] = mode.into();
            }
        }
        match self.format.as_str() {
            "" | "auto" => {}
            format @ ("openai" | "openrouter" | "zai" | "kimi" | "qwen" | "chat-template"
            | "qwen-chat-template") => {
                compat["thinkingFormat"] = format.into();
                if matches!(format, "openai" | "openrouter") {
                    compat["supportsReasoningEffort"] = true.into();
                }
            }
            _ => return Err("Choose a supported OMP thinking format, or use auto.".into()),
        }
        if compat.as_object().is_some_and(|o| !o.is_empty()) {
            fields["compat"] = compat;
        }
        Ok(fields)
    }
}

pub(crate) fn add_openai_compatible_provider(
    id: &str,
    name: &str,
    endpoint: &str,
    key: &str,
    model_ids: &[String],
    capabilities: &CompatibleCapabilities,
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
    if omp_provider(id) != id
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
            m.is_empty() || m.len() > 256 || m.chars().any(|c| c.is_whitespace() || c.is_control())
        })
    {
        return Err(
            "Enter 1–128 model IDs, separated by commas or newlines (up to 256 characters each)."
                .into(),
        );
    }
    let mut seen = HashSet::new();
    let models: Vec<_> = model_ids
        .iter()
        .filter(|id| seen.insert(id.as_str()))
        .collect();
    // OMP's `oauth` route resolves through AuthStorage (including stored
    // API keys) without requiring a plaintext apiKey in models.yml.
    Request::Add {
        provider: id,
        key,
        definition: json!({
            "name": name.trim(),
            "baseUrl": url.as_str().trim_end_matches('/'),
            "api": "openai-completions",
            "authHeader": true,
            "auth": "oauth",
            "models": models,
            "fields": capabilities.fields()?,
        }),
    }
    .run()
    .map(|_| ())
}

pub(crate) fn update_compatible_capabilities(
    provider_id: &str,
    model_ids: &[String],
    capabilities: &CompatibleCapabilities,
) -> Result<(), String> {
    if model_ids.is_empty() || model_ids.len() > 128 {
        return Err("Enter the exact IDs of the models you want to edit.".into());
    }
    let fields = capabilities.fields()?;
    if fields.as_object().is_some_and(|o| o.is_empty()) {
        return Err("Select at least one capability to change.".into());
    }
    Request::Update {
        provider: provider_id,
        models: model_ids,
        fields,
    }
    .run()
    .map(|_| ())
}

pub fn remove_custom_provider(provider: &str) -> Result<(), String> {
    Request::Remove { provider }.run().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compatible_models_preserve_sparse_efforts_and_wire_names() {
        let mut values = std::array::from_fn(|_| String::new());
        values[0] = "none".into();
        values[4] = "vendor-high".into();
        values[6] = "vendor-max".into();
        let mut form = CompatibleCapabilities {
            reasoning: Some(true),
            images: Some(true),
            enabled: [true, false, false, false, true, false, true],
            values,
            format: "openai".into(),
        };
        let fields = form.fields().unwrap();
        assert_eq!(fields["input"], json!(["text", "image"]));
        assert_eq!(fields["thinking"]["efforts"], json!(["high", "max"]));
        assert_eq!(
            fields["thinking"]["effortMap"],
            json!({"high":"vendor-high", "max":"vendor-max"})
        );
        assert_eq!(fields["compat"]["reasoningDisableMode"], "none-effort");
        form.enabled[0] = false;
        let fields = form.fields().unwrap();
        assert_eq!(fields["thinking"]["requiresEffort"], true);
        assert!(fields["compat"].get("reasoningDisableMode").is_none());
        form.reasoning = None;
        form.images = Some(false);
        assert_eq!(form.fields().unwrap(), json!({"input":["text"]}));
    }
}
