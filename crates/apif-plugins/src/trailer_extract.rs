use anyhow::Result;
use serde_json::Value;

use crate::{
    ArgTypeInfo, Plugin, PluginContext, PluginPurity, PluginResult, PluginSignature, TypeInfo,
};
use apif_assert::engine::AssertionResult;

#[derive(Debug, Clone, Default)]
pub struct TrailerExtractPlugin;

impl Plugin for TrailerExtractPlugin {
    fn name(&self) -> &'static str {
        "trailer"
    }

    fn description(&self) -> &'static str {
        "Extract value from gRPC metadata trailers"
    }

    fn signature(&self) -> PluginSignature {
        PluginSignature {
            return_type: TypeInfo::String,
            arg_types: &[ArgTypeInfo {
                expected: TypeInfo::String,
                required: true,
                default: None,
            }],
            purity: PluginPurity::ContextDependent,
            deterministic: true,
            idempotent: true,
            safe_for_rewrite: false,
            arg_names: &["name"],
            replacement: None,
        }
    }

    fn execute(&self, args: &[Value], context: &PluginContext) -> Result<PluginResult> {
        let trailer_name = match crate::metadata_name_arg(
            args,
            "@trailer requires 1 argument: the trailer name",
            "@trailer accepts only 1 argument",
            "@trailer argument must be a string",
        ) {
            Ok(name) => name,
            Err(message) => {
                return Ok(PluginResult::Assertion(AssertionResult::fail(message)));
            }
        };

        Ok(PluginResult::Value(
            crate::metadata_value(context.trailers, trailer_name)
                .cloned()
                .map(Value::String)
                .unwrap_or(Value::Null),
        ))
    }
}

#[derive(Debug, Clone, Default)]
pub struct HasTrailerPlugin;

impl Plugin for HasTrailerPlugin {
    fn name(&self) -> &'static str {
        "has_trailer"
    }

    fn description(&self) -> &'static str {
        "Check if gRPC metadata trailer exists (returns true/false)"
    }

    fn signature(&self) -> PluginSignature {
        PluginSignature {
            return_type: TypeInfo::Bool,
            arg_types: &[ArgTypeInfo {
                expected: TypeInfo::String,
                required: true,
                default: None,
            }],
            purity: PluginPurity::ContextDependent,
            deterministic: true,
            idempotent: true,
            safe_for_rewrite: true,
            arg_names: &["name"],
            replacement: None,
        }
    }

    fn execute(&self, args: &[Value], context: &PluginContext) -> Result<PluginResult> {
        let trailer_name = match crate::metadata_name_arg(
            args,
            "@has_trailer requires 1 argument: the trailer name",
            "@has_trailer accepts only 1 argument",
            "@has_trailer argument must be a string",
        ) {
            Ok(name) => name,
            Err(message) => {
                return Ok(PluginResult::Assertion(AssertionResult::fail(message)));
            }
        };

        let exists = crate::metadata_value(context.trailers, trailer_name).is_some();

        Ok(PluginResult::Value(Value::Bool(exists)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::LazyLock;

    static TRAILERS: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
        let mut t = HashMap::new();
        t.insert("x-status".to_string(), "success".to_string());
        t.insert("x-checksum".to_string(), "abc123".to_string());
        t.insert("x-processing-time-ms".to_string(), "42".to_string());
        t
    });

    fn create_context_with_trailers() -> PluginContext<'static> {
        PluginContext::new(&Value::Null)
            .with_headers(None)
            .with_trailers(Some(&TRAILERS))
    }

    fn create_context_no_trailers() -> PluginContext<'static> {
        PluginContext::new(&Value::Null)
    }

    #[test]
    fn trailer_plugin_exists() {
        let plugin = TrailerExtractPlugin;
        let context = create_context_with_trailers();

        let result = plugin
            .execute(&[Value::String("x-status".to_string())], &context)
            .unwrap();

        assert!(matches!(result, PluginResult::Value(Value::String(s)) if s == "success"));
    }

    #[test]
    fn trailer_plugin_case_insensitive() {
        let plugin = TrailerExtractPlugin;
        let context = create_context_with_trailers();

        let result1 = plugin
            .execute(&[Value::String("X-Status".to_string())], &context)
            .unwrap();

        let result2 = plugin
            .execute(&[Value::String("x-status".to_string())], &context)
            .unwrap();

        assert!(matches!(result1, PluginResult::Value(Value::String(s)) if s == "success"));
        assert!(matches!(result2, PluginResult::Value(Value::String(s)) if s == "success"));
    }

    #[test]
    fn trailer_plugin_not_found() {
        let plugin = TrailerExtractPlugin;
        let context = create_context_with_trailers();

        let result = plugin
            .execute(&[Value::String("x-nonexistent".to_string())], &context)
            .unwrap();

        assert!(matches!(result, PluginResult::Value(Value::Null)));
    }

    #[test]
    fn trailer_plugin_no_trailers() {
        let plugin = TrailerExtractPlugin;
        let context = create_context_no_trailers();

        let result = plugin
            .execute(&[Value::String("x-status".to_string())], &context)
            .unwrap();

        assert!(matches!(result, PluginResult::Value(Value::Null)));
    }

    #[test]
    fn trailer_plugin_no_args() {
        let plugin = TrailerExtractPlugin;
        let context = create_context_with_trailers();

        let result = plugin.execute(&[], &context).unwrap();

        assert!(
            matches!(
                &result,
                PluginResult::Assertion(AssertionResult::Fail { message, .. })
                    if message == "@trailer requires 1 argument: the trailer name"
            ),
            "got: {result:?}"
        );
    }

    #[test]
    fn trailer_plugin_too_many_args() {
        let plugin = TrailerExtractPlugin;
        let context = create_context_with_trailers();

        let result = plugin
            .execute(
                &[
                    Value::String("status".to_string()),
                    Value::String("extra".to_string()),
                ],
                &context,
            )
            .unwrap();

        assert!(
            matches!(
                &result,
                PluginResult::Assertion(AssertionResult::Fail { message, .. })
                    if message == "@trailer accepts only 1 argument"
            ),
            "got: {result:?}"
        );
    }

    #[test]
    fn trailer_plugin_wrong_type() {
        let plugin = TrailerExtractPlugin;
        let context = create_context_with_trailers();

        let result = plugin
            .execute(&[Value::Number(123.into())], &context)
            .unwrap();

        assert!(
            matches!(
                &result,
                PluginResult::Assertion(AssertionResult::Fail { message, .. })
                    if message == "@trailer argument must be a string"
            ),
            "got: {result:?}"
        );
    }

    #[test]
    fn trailer_plugin_checksum() {
        let plugin = TrailerExtractPlugin;
        let context = create_context_with_trailers();

        let result = plugin
            .execute(&[Value::String("x-checksum".to_string())], &context)
            .unwrap();

        assert!(matches!(result, PluginResult::Value(Value::String(s)) if s == "abc123"));
    }

    #[test]
    fn trailer_plugin_processing_time() {
        let plugin = TrailerExtractPlugin;
        let context = create_context_with_trailers();

        let result = plugin
            .execute(
                &[Value::String("x-processing-time-ms".to_string())],
                &context,
            )
            .unwrap();

        assert!(matches!(result, PluginResult::Value(Value::String(s)) if s == "42"));
    }

    #[test]
    fn trailer_plugin_name() {
        let plugin = TrailerExtractPlugin;
        assert_eq!(plugin.name(), "trailer");
    }

    #[test]
    fn trailer_plugin_description() {
        let plugin = TrailerExtractPlugin;
        assert!(plugin.description().contains("trailer"));
    }

    #[test]
    fn has_trailer_plugin_exists() {
        let plugin = HasTrailerPlugin;
        let context = create_context_with_trailers();

        let result = plugin
            .execute(&[Value::String("x-status".to_string())], &context)
            .unwrap();

        assert!(matches!(result, PluginResult::Value(Value::Bool(true))));
    }

    #[test]
    fn has_trailer_plugin_not_found() {
        let plugin = HasTrailerPlugin;
        let context = create_context_with_trailers();

        let result = plugin
            .execute(&[Value::String("x-missing".to_string())], &context)
            .unwrap();

        assert!(matches!(result, PluginResult::Value(Value::Bool(false))));
    }

    #[test]
    fn has_trailer_plugin_no_trailers() {
        let plugin = HasTrailerPlugin;
        let context = create_context_no_trailers();

        let result = plugin
            .execute(&[Value::String("x-status".to_string())], &context)
            .unwrap();

        assert!(matches!(result, PluginResult::Value(Value::Bool(false))));
    }

    #[test]
    fn has_trailer_plugin_case_insensitive() {
        let plugin = HasTrailerPlugin;
        let context = create_context_with_trailers();

        let result1 = plugin
            .execute(&[Value::String("X-Status".to_string())], &context)
            .unwrap();

        let result2 = plugin
            .execute(&[Value::String("x-status".to_string())], &context)
            .unwrap();

        assert!(matches!(result1, PluginResult::Value(Value::Bool(true))));
        assert!(matches!(result2, PluginResult::Value(Value::Bool(true))));
    }

    #[test]
    fn has_trailer_plugin_no_args() {
        let plugin = HasTrailerPlugin;
        let context = create_context_with_trailers();

        let result = plugin.execute(&[], &context).unwrap();

        assert!(
            matches!(
                &result,
                PluginResult::Assertion(AssertionResult::Fail { message, .. })
                    if message == "@has_trailer requires 1 argument: the trailer name"
            ),
            "got: {result:?}"
        );
    }

    #[test]
    fn has_trailer_plugin_too_many_args() {
        let plugin = HasTrailerPlugin;
        let context = create_context_with_trailers();

        let result = plugin
            .execute(
                &[
                    Value::String("x-status".to_string()),
                    Value::String("extra".to_string()),
                ],
                &context,
            )
            .unwrap();

        assert!(
            matches!(
                &result,
                PluginResult::Assertion(AssertionResult::Fail { message, .. })
                    if message == "@has_trailer accepts only 1 argument"
            ),
            "got: {result:?}"
        );
    }

    #[test]
    fn has_trailer_plugin_wrong_type() {
        let plugin = HasTrailerPlugin;
        let context = create_context_with_trailers();

        let result = plugin
            .execute(&[Value::Number(123.into())], &context)
            .unwrap();

        assert!(
            matches!(
                &result,
                PluginResult::Assertion(AssertionResult::Fail { message, .. })
                    if message == "@has_trailer argument must be a string"
            ),
            "got: {result:?}"
        );
    }

    #[test]
    fn has_trailer_plugin_name() {
        let plugin = HasTrailerPlugin;
        assert_eq!(plugin.name(), "has_trailer");
    }

    #[test]
    fn has_trailer_plugin_description() {
        let plugin = HasTrailerPlugin;
        assert!(plugin.description().contains("trailer"));
    }

    #[test]
    fn trailer_plugin_signatures_remain_distinct() {
        let extract = TrailerExtractPlugin.signature();
        let presence = HasTrailerPlugin.signature();

        assert_eq!(extract.return_type, TypeInfo::String);
        assert!(!extract.safe_for_rewrite);
        assert_eq!(presence.return_type, TypeInfo::Bool);
        assert!(presence.safe_for_rewrite);
    }
}
