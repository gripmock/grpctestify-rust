pub mod comparator;
pub mod diff;
pub mod engine;
pub mod operators;
pub mod registry;
mod result;

pub use comparator::JsonComparator;
pub use diff::get_json_diff;
pub use engine::{AssertionEngine, AssertionResult, EvalLayer};
pub use operators::cached_regex;
pub use registry::{
    AssertionTiming, NoopPluginRegistry, PluginApi, PluginContext, PluginRegistry, PluginResult,
};

#[cfg(test)]
mod tests {
    #[test]
    fn assertion_result_is_shared_without_changing_engine_path() {
        let result: crate::result::AssertionResult = crate::engine::AssertionResult::Pass;

        assert!(matches!(result, crate::result::AssertionResult::Pass));
    }
}
