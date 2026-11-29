use anyhow::Result;
use serde_json::Value;

use crate::{
    ArgTypeInfo, Plugin, PluginContext, PluginPurity, PluginResult, PluginSignature, TypeInfo,
};
use apif_assert::engine::AssertionResult;

#[derive(Debug, Clone, Default)]
pub struct HeaderExtractPlugin;

impl Plugin for HeaderExtractPlugin {
    fn name(&self) -> &'static str {
        "header"
    }

    fn description(&self) -> &'static str {
        "Extract value from gRPC metadata headers"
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
        let header_name = match crate::metadata_name_arg(
            args,
            "@header requires 1 argument: the header name",
            "@header accepts only 1 argument",
            "@header argument must be a string",
        ) {
            Ok(name) => name,
            Err(message) => {
                return Ok(PluginResult::Assertion(AssertionResult::fail(message)));
            }
        };

        Ok(PluginResult::Value(
            crate::metadata_value(context.headers, header_name)
                .cloned()
                .map(Value::String)
                .unwrap_or(Value::Null),
        ))
    }
}

#[derive(Debug, Clone, Default)]
pub struct HasHeaderPlugin;

impl Plugin for HasHeaderPlugin {
    fn name(&self) -> &'static str {
        "has_header"
    }

    fn description(&self) -> &'static str {
        "Check if gRPC metadata header exists (returns true/false)"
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
        let header_name = match crate::metadata_name_arg(
            args,
            "@has_header requires 1 argument: the header name",
            "@has_header accepts only 1 argument",
            "@has_header argument must be a string",
        ) {
            Ok(name) => name,
            Err(message) => {
                return Ok(PluginResult::Assertion(AssertionResult::fail(message)));
            }
        };

        let exists = crate::metadata_value(context.headers, header_name).is_some();

        Ok(PluginResult::Value(Value::Bool(exists)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::LazyLock;

    static HEADERS: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
        let mut h = HashMap::new();
        h.insert("content-type".to_string(), "application/json".to_string());
        h.insert("authorization".to_string(), "Bearer token123".to_string());
        h.insert("x-request-id".to_string(), "req-456".to_string());
        h
    });

    fn create_context_with_headers() -> PluginContext<'static> {
        PluginContext::new(&Value::Null)
            .with_headers(Some(&HEADERS))
            .with_trailers(None)
    }

    fn create_context_no_headers() -> PluginContext<'static> {
        PluginContext::new(&Value::Null)
    }

    #[test]
    fn header_plugin_exists() {
        let plugin = HeaderExtractPlugin;
        let context = create_context_with_headers();

        let result = plugin
            .execute(&[Value::String("authorization".to_string())], &context)
            .unwrap();

        assert!(matches!(result, PluginResult::Value(Value::String(s)) if s == "Bearer token123"));
    }

    #[test]
    fn header_plugin_case_insensitive() {
        let plugin = HeaderExtractPlugin;
        let context = create_context_with_headers();

        let result1 = plugin
            .execute(&[Value::String("Authorization".to_string())], &context)
            .unwrap();

        let result2 = plugin
            .execute(&[Value::String("AUTHORIZATION".to_string())], &context)
            .unwrap();

        let result3 = plugin
            .execute(&[Value::String("authorization".to_string())], &context)
            .unwrap();

        assert!(matches!(result1, PluginResult::Value(Value::String(s)) if s == "Bearer token123"));
        assert!(matches!(result2, PluginResult::Value(Value::String(s)) if s == "Bearer token123"));
        assert!(matches!(result3, PluginResult::Value(Value::String(s)) if s == "Bearer token123"));
    }

    #[test]
    fn header_plugin_not_found() {
        let plugin = HeaderExtractPlugin;
        let context = create_context_with_headers();

        let result = plugin
            .execute(&[Value::String("x-nonexistent".to_string())], &context)
            .unwrap();

        assert!(matches!(result, PluginResult::Value(Value::Null)));
    }

    #[test]
    fn header_plugin_no_headers() {
        let plugin = HeaderExtractPlugin;
        let context = create_context_no_headers();

        let result = plugin
            .execute(&[Value::String("authorization".to_string())], &context)
            .unwrap();

        assert!(matches!(result, PluginResult::Value(Value::Null)));
    }

    #[test]
    fn header_plugin_no_args() {
        let plugin = HeaderExtractPlugin;
        let context = create_context_with_headers();

        let result = plugin.execute(&[], &context).unwrap();

        assert!(
            matches!(
                &result,
                PluginResult::Assertion(AssertionResult::Fail { message, .. })
                    if message == "@header requires 1 argument: the header name"
            ),
            "got: {result:?}"
        );
    }

    #[test]
    fn header_plugin_too_many_args() {
        let plugin = HeaderExtractPlugin;
        let context = create_context_with_headers();

        let result = plugin
            .execute(
                &[
                    Value::String("auth".to_string()),
                    Value::String("extra".to_string()),
                ],
                &context,
            )
            .unwrap();

        assert!(
            matches!(
                &result,
                PluginResult::Assertion(AssertionResult::Fail { message, .. })
                    if message == "@header accepts only 1 argument"
            ),
            "got: {result:?}"
        );
    }

    #[test]
    fn header_plugin_wrong_type() {
        let plugin = HeaderExtractPlugin;
        let context = create_context_with_headers();

        let result = plugin
            .execute(&[Value::Number(123.into())], &context)
            .unwrap();

        assert!(
            matches!(
                &result,
                PluginResult::Assertion(AssertionResult::Fail { message, .. })
                    if message == "@header argument must be a string"
            ),
            "got: {result:?}"
        );
    }

    #[test]
    fn header_plugin_x_request_id() {
        let plugin = HeaderExtractPlugin;
        let context = create_context_with_headers();

        let result = plugin
            .execute(&[Value::String("x-request-id".to_string())], &context)
            .unwrap();

        assert!(matches!(result, PluginResult::Value(Value::String(s)) if s == "req-456"));
    }

    #[test]
    fn header_plugin_content_type() {
        let plugin = HeaderExtractPlugin;
        let context = create_context_with_headers();

        let result = plugin
            .execute(&[Value::String("content-type".to_string())], &context)
            .unwrap();

        assert!(matches!(result, PluginResult::Value(Value::String(s)) if s == "application/json"));
    }

    #[test]
    fn header_plugin_name() {
        let plugin = HeaderExtractPlugin;
        assert_eq!(plugin.name(), "header");
    }

    #[test]
    fn header_plugin_description() {
        let plugin = HeaderExtractPlugin;
        assert!(plugin.description().contains("header"));
    }

    #[test]
    fn has_header_plugin_exists() {
        let plugin = HasHeaderPlugin;
        let context = create_context_with_headers();

        let result = plugin
            .execute(&[Value::String("authorization".to_string())], &context)
            .unwrap();

        assert!(matches!(result, PluginResult::Value(Value::Bool(true))));
    }

    #[test]
    fn has_header_plugin_not_found() {
        let plugin = HasHeaderPlugin;
        let context = create_context_with_headers();

        let result = plugin
            .execute(&[Value::String("x-nonexistent".to_string())], &context)
            .unwrap();

        assert!(matches!(result, PluginResult::Value(Value::Bool(false))));
    }

    #[test]
    fn has_header_plugin_no_headers() {
        let plugin = HasHeaderPlugin;
        let context = create_context_no_headers();

        let result = plugin
            .execute(&[Value::String("authorization".to_string())], &context)
            .unwrap();

        assert!(matches!(result, PluginResult::Value(Value::Bool(false))));
    }

    #[test]
    fn has_header_plugin_case_insensitive() {
        let plugin = HasHeaderPlugin;
        let context = create_context_with_headers();

        let result1 = plugin
            .execute(&[Value::String("Authorization".to_string())], &context)
            .unwrap();

        let result2 = plugin
            .execute(&[Value::String("AUTHORIZATION".to_string())], &context)
            .unwrap();

        assert!(matches!(result1, PluginResult::Value(Value::Bool(true))));
        assert!(matches!(result2, PluginResult::Value(Value::Bool(true))));
    }

    #[test]
    fn has_header_plugin_no_args() {
        let plugin = HasHeaderPlugin;
        let context = create_context_with_headers();

        let result = plugin.execute(&[], &context).unwrap();

        assert!(
            matches!(
                &result,
                PluginResult::Assertion(AssertionResult::Fail { message, .. })
                    if message == "@has_header requires 1 argument: the header name"
            ),
            "got: {result:?}"
        );
    }

    #[test]
    fn has_header_plugin_name() {
        let plugin = HasHeaderPlugin;
        assert_eq!(plugin.name(), "has_header");
    }

    #[test]
    fn has_header_plugin_description() {
        let plugin = HasHeaderPlugin;
        assert!(plugin.description().contains("header"));
    }

    #[test]
    fn has_header_plugin_too_many_args() {
        let plugin = HasHeaderPlugin;
        let context = create_context_with_headers();

        let result = plugin
            .execute(
                &[
                    Value::String("authorization".to_string()),
                    Value::String("extra".to_string()),
                ],
                &context,
            )
            .unwrap();

        assert!(
            matches!(
                &result,
                PluginResult::Assertion(AssertionResult::Fail { message, .. })
                    if message == "@has_header accepts only 1 argument"
            ),
            "got: {result:?}"
        );
    }

    #[test]
    fn has_header_plugin_wrong_type() {
        let plugin = HasHeaderPlugin;
        let context = create_context_with_headers();

        let result = plugin
            .execute(&[Value::Number(123.into())], &context)
            .unwrap();

        assert!(
            matches!(
                &result,
                PluginResult::Assertion(AssertionResult::Fail { message, .. })
                    if message == "@has_header argument must be a string"
            ),
            "got: {result:?}"
        );
    }

    #[test]
    fn header_plugin_signatures_remain_distinct() {
        let extract = HeaderExtractPlugin.signature();
        let presence = HasHeaderPlugin.signature();

        assert_eq!(extract.return_type, TypeInfo::String);
        assert!(!extract.safe_for_rewrite);
        assert_eq!(presence.return_type, TypeInfo::Bool);
        assert!(presence.safe_for_rewrite);
    }
}
