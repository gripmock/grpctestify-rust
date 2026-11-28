#![allow(clippy::unwrap_used, clippy::expect_used)]

pub use crate::type_info::{ArgTypeInfo, TypeInfo, TypedPluginSignature};

use anyhow::Result;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use apif_assert::registry;
use apif_ast::text_scanner::{CommentRules, TextScanner, TextState};

pub use registry::{AssertionTiming, PluginContext, PluginResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginPurity {
    Pure,
    ContextDependent,
    Impure,
}

#[derive(Debug, Clone, Copy)]
pub struct PluginSignature {
    pub return_type: TypeInfo,
    pub arg_types: &'static [ArgTypeInfo],
    pub purity: PluginPurity,
    pub deterministic: bool,
    pub idempotent: bool,
    pub safe_for_rewrite: bool,
    pub arg_names: &'static [&'static str],
    pub replacement: Option<&'static str>,
}

impl Default for PluginSignature {
    fn default() -> Self {
        Self {
            return_type: TypeInfo::Any,
            arg_types: &[],
            purity: PluginPurity::Impure,
            deterministic: false,
            idempotent: false,
            safe_for_rewrite: false,
            arg_names: &[],
            replacement: None,
        }
    }
}

pub trait Plugin: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn execute(&self, args: &[Value], context: &PluginContext) -> Result<PluginResult>;

    fn signature(&self) -> PluginSignature {
        PluginSignature::default()
    }
}

pub fn normalize_plugin_name(name: &str) -> &str {
    let trimmed = name.trim();
    trimmed.strip_prefix('@').unwrap_or(trimmed)
}

pub fn extract_plugin_call_name(expr: &str) -> Option<String> {
    let e = expr.trim();
    if !e.starts_with('@') || !e.ends_with(')') {
        return None;
    }

    let open = e.find('(')?;
    if open <= 1 {
        return None;
    }

    if !call_closes_at_end(&e[open + 1..]) {
        return None;
    }

    Some(e[1..open].trim().to_string())
}

fn call_closes_at_end(after_open: &str) -> bool {
    TextScanner::with_initial_depth(after_open, CommentRules::default(), 1)
        .find(|item| item.state == TextState::InCode && item.ch == ')' && item.bracket_depth == 0)
        .is_some_and(|item| item.position == after_open.len() - 1)
}

pub fn plugin_signature_map() -> HashMap<String, PluginSignature> {
    PluginManager::new()
        .list()
        .into_iter()
        .map(|plugin| (plugin.name().to_string(), plugin.signature()))
        .collect()
}

pub static PLUGIN_SIGNATURES: LazyLock<HashMap<String, PluginSignature>> =
    LazyLock::new(plugin_signature_map);

pub struct PluginManager {
    plugins: HashMap<String, Arc<dyn Plugin>>,
    plugin_apis: HashMap<String, Arc<dyn apif_assert::registry::PluginApi>>,
}

impl PluginManager {
    pub fn new() -> Self {
        let mut manager = Self {
            plugins: HashMap::new(),
            plugin_apis: HashMap::new(),
        };
        manager.register_defaults();
        manager
    }

    fn register_defaults(&mut self) {
        self.register_with_name(
            "is_uuid",
            Arc::new(RenamedPlugin {
                inner: Arc::new(crate::uuid::UuidPlugin),
                new_name: "is_uuid",
                replacement: None,
            }),
        );
        self.register_with_name(
            "is_email",
            Arc::new(RenamedPlugin {
                inner: Arc::new(crate::email::EmailPlugin),
                new_name: "is_email",
                replacement: None,
            }),
        );
        self.register_with_name(
            "is_ip",
            Arc::new(RenamedPlugin {
                inner: Arc::new(crate::ip::IpPlugin),
                new_name: "is_ip",
                replacement: None,
            }),
        );
        self.register_with_name(
            "is_url",
            Arc::new(RenamedPlugin {
                inner: Arc::new(crate::url::UrlPlugin),
                new_name: "is_url",
                replacement: None,
            }),
        );
        self.register_with_name(
            "is_timestamp",
            Arc::new(RenamedPlugin {
                inner: Arc::new(crate::timestamp::TimestampPlugin),
                new_name: "is_timestamp",
                replacement: None,
            }),
        );
        self.register_with_name(
            "is_empty",
            Arc::new(RenamedPlugin {
                inner: Arc::new(crate::empty::EmptyPlugin),
                new_name: "is_empty",
                replacement: None,
            }),
        );

        self.register(Arc::new(crate::header_extract::HeaderExtractPlugin));
        self.register(Arc::new(crate::header_extract::HasHeaderPlugin));
        self.register(Arc::new(crate::trailer_extract::TrailerExtractPlugin));
        self.register(Arc::new(crate::trailer_extract::HasTrailerPlugin));
        self.register(Arc::new(crate::len::LenPlugin));
        self.register(Arc::new(crate::env::EnvPlugin));
        self.register(Arc::new(crate::regex::RegexPlugin));
        self.register(Arc::new(crate::status::StatusPlugin));
        self.register(Arc::new(crate::timing::ElapsedMsPlugin));
        self.register(Arc::new(crate::timing::TotalElapsedMsPlugin));
        self.register(Arc::new(crate::timing::ScopeMessageCountPlugin));
        self.register(Arc::new(crate::timing::ScopeIndexPlugin));

        self.register(Arc::new(crate::has_value::HasValuePlugin));
        self.register(Arc::new(crate::is_base64::IsBase64Plugin));
        self.register(Arc::new(crate::is_json::IsJsonPlugin));
        self.register(Arc::new(crate::schema::SchemaPlugin));

        crate::type_methods::register_all(self);
    }

    pub fn register(&mut self, plugin: Arc<dyn Plugin>) {
        self.register_entry(plugin.name().to_string(), plugin);
    }

    pub fn register_with_name(&mut self, name: &str, plugin: Arc<dyn Plugin>) {
        self.register_entry(name.to_string(), plugin);
    }

    fn register_entry(&mut self, name: String, plugin: Arc<dyn Plugin>) {
        let api: Arc<dyn apif_assert::registry::PluginApi> =
            Arc::new(PluginApiWrapper(plugin.clone()));
        self.plugins.insert(name.clone(), plugin);
        self.plugin_apis.insert(name, api);
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Plugin>> {
        let normalized = normalize_plugin_name(name);
        self.plugins.get(normalized).cloned()
    }

    pub fn list(&self) -> Vec<Arc<dyn Plugin>> {
        self.plugins.values().cloned().collect()
    }
}

impl Default for PluginManager {
    fn default() -> Self {
        Self::new()
    }
}

struct RenamedPlugin {
    inner: Arc<dyn Plugin>,
    new_name: &'static str,
    replacement: Option<&'static str>,
}

impl Plugin for RenamedPlugin {
    fn name(&self) -> &str {
        self.new_name
    }
    fn description(&self) -> &str {
        self.inner.description()
    }
    fn execute(&self, args: &[Value], context: &PluginContext) -> Result<PluginResult> {
        self.inner.execute(args, context)
    }
    fn signature(&self) -> PluginSignature {
        let mut sig = self.inner.signature();
        sig.replacement = self.replacement;
        sig
    }
}

struct PluginApiWrapper(Arc<dyn Plugin>);

impl apif_assert::registry::PluginApi for PluginApiWrapper {
    fn execute(
        &self,
        args: &[serde_json::Value],
        context: &apif_assert::registry::PluginContext,
    ) -> anyhow::Result<apif_assert::registry::PluginResult> {
        let ctx = apif_assert::PluginContext {
            response: context.response,
            headers: context.headers,
            trailers: context.trailers,
            timing: context.timing,
            protocol: context.protocol,
        };
        let result = self.0.execute(args, &ctx)?;
        match result {
            apif_assert::PluginResult::Assertion(a) => {
                Ok(apif_assert::registry::PluginResult::Assertion(a))
            }
            apif_assert::PluginResult::Value(v) => {
                Ok(apif_assert::registry::PluginResult::Value(v))
            }
        }
    }
}

impl apif_assert::registry::PluginRegistry for PluginManager {
    fn get_plugin(
        &self,
        name: &str,
    ) -> Option<std::sync::Arc<dyn apif_assert::registry::PluginApi>> {
        let normalized = normalize_plugin_name(name);
        self.plugin_apis.get(normalized).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_manager_new() {
        let manager = PluginManager::new();
        assert!(!manager.plugins.is_empty());
    }

    #[test]
    fn plugin_manager_register() {
        let mut manager = PluginManager::new();
        let plugin = Arc::new(crate::uuid::UuidPlugin);
        manager.register(plugin);
        assert!(manager.plugins.contains_key("uuid"));
    }

    #[test]
    fn plugin_manager_get() {
        let manager = PluginManager::new();
        let plugin = manager.get("is_uuid");
        assert!(plugin.is_some());
        assert_eq!(plugin.unwrap().name(), "is_uuid");
    }

    #[test]
    fn plugin_manager_rejects_deprecated_builtin_aliases() {
        let manager = PluginManager::new();
        for alias in [
            "uuid",
            "email",
            "ip",
            "url",
            "timestamp",
            "empty",
            "scope_message_count",
            "scope_index",
        ] {
            assert!(manager.get(alias).is_none(), "{alias} should be rejected");
        }
        for canonical in [
            "is_uuid",
            "is_email",
            "is_ip",
            "is_url",
            "is_timestamp",
            "is_empty",
            "scope.message_count",
            "scope.index",
        ] {
            assert!(
                manager.get(canonical).is_some(),
                "{canonical} should remain registered"
            );
        }
    }

    #[test]
    fn plugin_manager_get_accepts_at_prefix() {
        let manager = PluginManager::new();
        let plugin = manager.get("@is_uuid");
        assert!(plugin.is_some());
        assert_eq!(plugin.unwrap().name(), "is_uuid");
    }

    #[test]
    fn plugin_manager_list() {
        let manager = PluginManager::new();
        let plugins = manager.list();
        assert!(plugins.len() >= 8);
    }

    #[test]
    fn plugin_manager_has_header_registered() {
        let manager = PluginManager::new();
        let plugin = manager.get("has_header");
        assert!(plugin.is_some(), "has_header plugin should be registered");
        assert_eq!(plugin.unwrap().name(), "has_header");
    }

    #[test]
    fn plugin_manager_empty_registered() {
        let manager = PluginManager::new();
        let plugin = manager.get("is_empty");
        assert!(plugin.is_some(), "empty plugin should be registered");
        assert_eq!(plugin.unwrap().name(), "is_empty");
    }

    #[test]
    fn plugin_manager_has_trailer_registered() {
        let manager = PluginManager::new();
        let plugin = manager.get("has_trailer");
        assert!(plugin.is_some(), "has_trailer plugin should be registered");
        assert_eq!(plugin.unwrap().name(), "has_trailer");
    }

    #[test]
    fn signature_metadata_empty() {
        let manager = PluginManager::new();
        let signature = manager.get("is_empty").unwrap().signature();
        assert_eq!(signature.return_type, TypeInfo::Bool);
        assert_eq!(signature.purity, PluginPurity::Pure);
        assert!(signature.deterministic);
        assert!(signature.idempotent);
        assert!(signature.safe_for_rewrite);
    }

    #[test]
    fn signature_metadata_env() {
        let manager = PluginManager::new();
        let signature = manager.get("env").unwrap().signature();
        assert_eq!(signature.return_type, TypeInfo::String);
        assert_eq!(signature.purity, PluginPurity::Impure);
        assert!(!signature.deterministic);
        assert!(!signature.idempotent);
        assert!(!signature.safe_for_rewrite);
    }

    #[test]
    fn all_plugin_contracts() {
        let manager = PluginManager::new();
        let plugins = manager.list();
        assert!(!plugins.is_empty(), "should have registered plugins");

        for plugin in &plugins {
            let name = plugin.name();
            assert!(!name.is_empty(), "plugin name must not be empty");

            let desc = plugin.description();
            assert!(
                !desc.is_empty(),
                "plugin {} description must not be empty",
                name
            );

            let sig = plugin.signature();

            if name.starts_with("is_") {
                assert!(
                    sig.replacement.is_none(),
                    "canonical plugin {} should not have replacement",
                    name
                );
            }

            let canonical = format!("is_{}", name);
            if manager.get(&canonical).is_some() && name != canonical {
                assert_eq!(
                    sig.replacement,
                    Some(canonical.as_str()),
                    "deprecated plugin {} should have replacement pointing to {}",
                    name,
                    canonical
                );
            }
        }
    }

    #[test]
    fn plugin_api_wrapper() {
        use apif_assert::registry::PluginRegistry;

        let manager = PluginManager::new();
        let api = manager
            .get_plugin("is_uuid")
            .expect("is_uuid should be registered");

        let result = api
            .execute(
                &[serde_json::Value::String(
                    "550e8400-e29b-41d4-a716-446655440000".into(),
                )],
                &apif_assert::registry::PluginContext {
                    response: &serde_json::Value::Null,
                    headers: None,
                    trailers: None,
                    timing: None,
                    protocol: None,
                },
            )
            .unwrap();
        match result {
            apif_assert::registry::PluginResult::Assertion(
                apif_assert::engine::AssertionResult::Pass,
            ) => {}
            _ => panic!("Expected Pass assertion result"),
        }
    }

    #[test]
    fn plugin_manager_get_plugin_via_registry() {
        use apif_assert::registry::PluginRegistry;

        let manager = PluginManager::new();

        let plugin = manager.get_plugin("@is_uuid");
        assert!(plugin.is_some(), "should find @is_uuid");

        let plugin = manager.get_plugin("uuid");
        assert!(
            plugin.is_none(),
            "deprecated alias should not be registered"
        );
    }

    #[test]
    fn plugin_manager_get_plugin_returns_none_for_unknown() {
        use apif_assert::registry::PluginRegistry;

        let manager = PluginManager::new();
        assert!(manager.get_plugin("nonexistent_plugin").is_none());
    }

    #[test]
    fn renamed_plugin_description() {
        let manager = PluginManager::new();

        let is_uuid = manager.get("is_uuid").unwrap();
        assert_eq!(is_uuid.description(), crate::uuid::UuidPlugin.description());
    }

    #[test]
    fn plugin_manager_default() {
        let manager = PluginManager::default();
        let plugins = manager.list();
        assert!(!plugins.is_empty());
    }

    #[test]
    fn plugin_signature_map_has_entries() {
        let map = plugin_signature_map();
        assert!(!map.is_empty(), "plugin signature map should not be empty");

        assert!(!map.contains_key("uuid"), "deprecated alias must be absent");
        assert!(
            map.contains_key("is_uuid"),
            "is_uuid should be in signature map"
        );
        assert!(
            map.contains_key("is_email"),
            "is_email should be in signature map"
        );
        assert!(map.contains_key("len"), "len should be in signature map");
    }

    #[test]
    fn extract_plugin_call_name_various() {
        assert_eq!(extract_plugin_call_name("@uuid(.x)").unwrap(), "uuid");
        assert_eq!(
            extract_plugin_call_name("@url.scheme(.x)").unwrap(),
            "url.scheme"
        );
        assert_eq!(
            extract_plugin_call_name("@is_email(.x)").unwrap(),
            "is_email"
        );

        assert!(
            extract_plugin_call_name("uuid(.x)").is_none(),
            "missing @ prefix"
        );
        assert!(extract_plugin_call_name("@is_empty(.a) and @is_empty(.b)").is_none());
        assert!(extract_plugin_call_name("@is_empty(.a) == false").is_none());
        assert_eq!(
            extract_plugin_call_name("@len(f(.a, g(.b)))").unwrap(),
            "len"
        );
        assert_eq!(
            extract_plugin_call_name(r#"@regex(.x, ")")"#).unwrap(),
            "regex"
        );

        assert!(
            extract_plugin_call_name("@uuid").is_none(),
            "missing parens"
        );
        assert!(extract_plugin_call_name("@()").is_none(), "empty name");
        assert!(extract_plugin_call_name("").is_none(), "empty string");
    }

    #[test]
    fn test_normalize_plugin_name() {
        assert_eq!(normalize_plugin_name("@uuid"), "uuid");
        assert_eq!(normalize_plugin_name("uuid"), "uuid");
        assert_eq!(normalize_plugin_name(" @uuid "), "uuid");
        assert_eq!(normalize_plugin_name(" "), "");
    }
}
