use std::collections::HashMap;

use libsecret::{Schema, SchemaAttributeType, SchemaFlags};

fn api_key_schema() -> Schema {
    let mut attrs = HashMap::new();
    attrs.insert("provider_id", SchemaAttributeType::String);
    Schema::new(
        "io.github.fedora_harness.ProviderKey",
        SchemaFlags::NONE,
        attrs,
    )
}

fn provider_attrs(provider_id: &str) -> HashMap<&'static str, String> {
    let mut attrs = HashMap::new();
    attrs.insert("provider_id", provider_id.to_string());
    attrs
}

/// Stores an API key securely in GNOME Keyring / Secret Service via `libsecret`.
/// Never writes secrets to plaintext config files or SQLite.
pub async fn store_api_key(provider_id: &str, secret: &str) -> Result<(), String> {
    let label = format!("Fedora Harness API Key ({provider_id})");
    let schema = api_key_schema();
    let attrs = provider_attrs(provider_id);
    let attr_refs: HashMap<&str, &str> = attrs.iter().map(|(k, v)| (*k, v.as_str())).collect();
    libsecret::password_store_future(
        Some(&schema),
        attr_refs,
        Some(libsecret::COLLECTION_DEFAULT),
        &label,
        secret,
    )
    .await
    .map_err(|e| format!("Secret Service unavailable: {e}"))
}

/// Looks up an API key from GNOME Keyring / Secret Service.
/// Returns `Ok(None)` when no key is stored or when no keyring daemon is running.
pub async fn lookup_api_key(provider_id: &str) -> Result<Option<String>, String> {
    let schema = api_key_schema();
    let attrs = provider_attrs(provider_id);
    let attr_refs: HashMap<&str, &str> = attrs.iter().map(|(k, v)| (*k, v.as_str())).collect();
    match libsecret::password_lookup_future(Some(&schema), attr_refs).await {
        Ok(opt) => Ok(opt.map(|s| s.to_string())),
        Err(e) => {
            tracing::debug!("libsecret lookup skipped ({provider_id}): {e}");
            Err(format!("Secret Service unavailable: {e}"))
        }
    }
}

/// Removes an API key from GNOME Keyring / Secret Service.
pub async fn clear_api_key(provider_id: &str) -> Result<(), String> {
    let schema = api_key_schema();
    let attrs = provider_attrs(provider_id);
    let attr_refs: HashMap<&str, &str> = attrs.iter().map(|(k, v)| (*k, v.as_str())).collect();
    libsecret::password_clear_future(Some(&schema), attr_refs)
        .await
        .map(|_| ())
        .map_err(|e| format!("Secret Service unavailable: {e}"))
}
