pub mod core;
pub mod email;
pub mod empty;
pub mod env;
pub mod has_value;
pub mod header_extract;
pub mod ip;
pub mod is_base64;
pub mod is_json;
pub mod len;
pub mod macros;
pub mod marketplace;
pub mod regex;
pub mod rhai_plugin;
pub mod rhai_stdlib;
pub mod schema;
pub mod status;
pub mod timestamp;
pub mod timing;
pub mod trailer_extract;
pub mod trust;
pub mod type_info;
pub mod type_methods;
pub mod url;
pub mod uuid;

pub use type_info::{ArgTypeInfo, TypeInfo, TypedPluginSignature};

pub use core::{
    PLUGIN_SIGNATURES, Plugin, PluginManager, PluginPurity, PluginSignature,
    extract_plugin_call_name, normalize_plugin_name, plugin_signature_map,
};

pub use apif_assert::{AssertionTiming, PluginContext, PluginResult};

pub(crate) fn metadata_value<'a>(
    values: Option<&'a std::collections::HashMap<String, String>>,
    name: &str,
) -> Option<&'a String> {
    let name = name.to_lowercase();
    values?
        .iter()
        .find(|(key, _)| key.to_lowercase() == name)
        .map(|(_, value)| value)
}

pub(crate) fn metadata_name_arg<'a>(
    args: &'a [serde_json::Value],
    missing: &'static str,
    extra: &'static str,
    wrong_type: &'static str,
) -> Result<&'a str, &'static str> {
    match args {
        [] => Err(missing),
        [serde_json::Value::String(name)] => Ok(name),
        [_] => Err(wrong_type),
        _ => Err(extra),
    }
}
