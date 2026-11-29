use std::{
    collections::HashMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

use anyhow::{Context as _, anyhow};
use boa_engine::{
    Context, JsError, Source, builtins::promise::PromiseState, job::SimpleJobExecutor,
    module::IdleModuleLoader, object::builtins::JsPromise,
};
use serde_json::Value;

pub(crate) struct HookEvaluation {
    pub logs: Vec<String>,
    pub assertions: Vec<crate::state::AssertionRecord>,
}

const LOOP_ITERATION_LIMIT: u64 = 100_000;
const STACK_SIZE_LIMIT: usize = 2_048;
const RECURSION_LIMIT: usize = 128;
const HOOK_EXECUTION_TIMEOUT: Duration = Duration::from_secs(1);

#[cfg(test)]
fn evaluate_hook(
    source: &str,
    variables: &mut HashMap<String, Value>,
    request_variables: &mut HashMap<String, Value>,
    response: Option<&Value>,
) -> anyhow::Result<Vec<String>> {
    let mut global_headers = HashMap::new();
    Ok(evaluate_hook_with_scopes(
        source,
        variables,
        request_variables,
        &HashMap::new(),
        &HashMap::new(),
        &mut global_headers,
        response,
    )?
    .logs)
}

pub(crate) fn evaluate_hook_with_scopes(
    source: &str,
    variables: &mut HashMap<String, Value>,
    request_variables: &mut HashMap<String, Value>,
    file_variables: &HashMap<String, Value>,
    environment_variables: &HashMap<String, Value>,
    global_headers: &mut HashMap<String, String>,
    response: Option<&Value>,
) -> anyhow::Result<HookEvaluation> {
    let mut context = Context::builder()
        .module_loader(Rc::new(IdleModuleLoader))
        .build()
        .map_err(|error| anyhow!("failed to initialize JavaScript hook runtime: {error}"))?;
    let limits = context.runtime_limits_mut();
    limits.set_loop_iteration_limit(LOOP_ITERATION_LIMIT);
    limits.set_stack_size_limit(STACK_SIZE_LIMIT);
    limits.set_recursion_limit(RECURSION_LIMIT);

    let variables_json = serde_json::to_string(variables)?;
    let variables_literal = serde_json::to_string(&variables_json)?;
    let request_variables_json = serde_json::to_string(request_variables)?;
    let request_variables_literal = serde_json::to_string(&request_variables_json)?;
    let file_variables_json = serde_json::to_string(file_variables)?;
    let file_variables_literal = serde_json::to_string(&file_variables_json)?;
    let environment_variables_json = serde_json::to_string(environment_variables)?;
    let environment_variables_literal = serde_json::to_string(&environment_variables_json)?;
    let global_headers_json = serde_json::to_string(global_headers)?;
    let global_headers_literal = serde_json::to_string(&global_headers_json)?;
    let response_json = response.map(serde_json::to_string).transpose()?;
    let response_test_api = if response.is_some() {
        r#",
          test: (name, callback) => {
            if (typeof name !== 'string') throw new TypeError('client.test requires a string name');
            if (typeof callback !== 'function') throw new TypeError('client.test requires a function');
            globalThis.__hookTests.push({ name, callback });
          },
          assert: (condition, message) => {
            if (typeof condition !== 'boolean') throw new TypeError('client.assert requires a boolean condition');
            if (message !== undefined && typeof message !== 'string') throw new TypeError('client.assert requires a string message');
            if (!condition) throw new Error(message === undefined ? 'Assertion failed' : message);
          }"#
    } else {
        ""
    };
    let mut setup = format!(
        "globalThis.__hookVars = Object.assign(Object.create(null), JSON.parse({variables_literal})); \
         globalThis.__requestVars = Object.assign(Object.create(null), JSON.parse({request_variables_literal})); \
         globalThis.__fileVars = Object.assign(Object.create(null), JSON.parse({file_variables_literal})); \
         globalThis.__environmentVars = Object.assign(Object.create(null), JSON.parse({environment_variables_literal})); \
         globalThis.__globalHeaders = Object.assign(Object.create(null), JSON.parse({global_headers_literal})); \
         globalThis.__hookLogs = []; \
         globalThis.__hookTests = []; \
         const requestScope = Object.freeze({{ \
           get: name => globalThis.__requestVars[String(name)], \
           set: (name, value) => {{ \
             const serialized = JSON.stringify(value); \
             if (serialized === undefined) throw new TypeError('request values must be JSON-compatible'); \
             globalThis.__requestVars[String(name)] = JSON.parse(serialized); \
           }} \
         }}); \
         const environmentScope = Object.freeze({{ \
           get: name => globalThis.__environmentVars[String(name)] \
         }}); \
         globalThis.client = Object.freeze({{ \
           global: Object.freeze({{ \
             set: (name, value) => {{ \
               const serialized = JSON.stringify(value); \
               if (serialized === undefined) throw new TypeError('global values must be JSON-compatible'); \
               globalThis.__hookVars[String(name)] = JSON.parse(serialized); \
             }}, \
             get: name => globalThis.__hookVars[String(name)], \
             isEmpty: () => Object.keys(globalThis.__hookVars).length === 0, \
             clear: name => delete globalThis.__hookVars[String(name)], \
             clearAll: () => {{ globalThis.__hookVars = Object.create(null); }}, \
             headers: Object.freeze({{ \
               set: (name, value) => {{ \
                 const key = String(name).toLowerCase(); \
                 if (value === null) {{ delete globalThis.__globalHeaders[key]; return; }} \
                 if (typeof value !== 'string') throw new TypeError('header values must be strings or null'); \
                 globalThis.__globalHeaders[key] = value; \
               }}, \
               clear: name => delete globalThis.__globalHeaders[String(name).toLowerCase()] \
             }}) \
           }}), \
           variables: Object.freeze({{ \
             get: name => requestScope.get(name), \
             set: (name, value) => requestScope.set(name, value), \
             global: Object.freeze({{ \
               get: name => globalThis.__hookVars[String(name)], \
               set: (name, value) => client.global.set(name, value) \
             }}), \
             environment: environmentScope, \
             file: Object.freeze({{ get: name => globalThis.__fileVars[String(name)] }}), \
             request: requestScope \
          }}), \
          log: (...values) => globalThis.__hookLogs.push(values.map(value => \
            typeof value === 'string' ? value : JSON.stringify(value)).join(' ')) \
          {response_test_api} \
        }}); \
         globalThis.request = Object.freeze({{ variables: requestScope, environment: environmentScope }});"
    );
    if let Some(response_json) = response_json {
        setup.push_str(&format!(
            "(() => {{ \
               const freeze = value => {{ \
                 if (value && typeof value === 'object' && !Object.isFrozen(value)) {{ \
                   Object.freeze(value); \
                   Object.values(value).forEach(freeze); \
                 }} \
                 return value; \
               }}; \
               const data = JSON.parse({}); \
               const headerValues = data.headerValues; \
               delete data.headerValues; \
               const headers = data.headers; \
               headers.valueOf = name => {{ \
                 const key = Object.keys(headers).find(key => key.toLowerCase() === String(name).toLowerCase()); \
                 return key === undefined ? null : headers[key]; \
               }}; \
               headers.valuesOf = name => {{ \
                 return (headerValues[String(name).toLowerCase()] || []).slice(); \
               }}; \
               Object.defineProperty(globalThis, 'response', {{ \
                 value: freeze(data), writable: false, configurable: false \
               }}); \
             }})();",
            serde_json::to_string(&response_json)?
        ));
    }
    context
        .eval(Source::from_bytes(&setup))
        .map_err(|error| anyhow!("failed to initialize JavaScript hook globals: {error}"))?;
    let hook_source = format!("(async () => {{\n{source}\n}})()");
    let hook_promise = context
        .eval(Source::from_bytes(&hook_source))
        .map_err(|error| anyhow!("JavaScript hook failed: {error}"))?
        .as_promise()
        .ok_or_else(|| anyhow!("JavaScript hook did not return a promise"))?;
    await_promise(&mut context, hook_promise, "JavaScript hook")?;

    let assertions = if response.is_some() {
        let tests_promise = context
            .eval(Source::from_bytes(
                "(async () => { \
                   const results = []; \
                   for (const test of globalThis.__hookTests) { \
                     try { await test.callback(); results.push({ name: test.name, passed: true }); } \
                     catch (error) { \
                       results.push({ name: test.name, passed: false, message: String(error?.message ?? error) }); \
                     } \
                   } \
                   return results; \
                 })()",
            ))
            .map_err(|error| anyhow!("failed to run JavaScript response tests: {error}"))?
            .as_promise()
            .ok_or_else(|| anyhow!("JavaScript response tests did not return a promise"))?;
        let tests = await_promise(&mut context, tests_promise, "JavaScript response tests")?
            .to_json(&mut context)
            .map_err(|error| {
                anyhow!("failed to convert JavaScript response tests to JSON: {error}")
            })?
            .ok_or_else(|| anyhow!("JavaScript response tests must be a JSON array"))?;
        tests
            .as_array()
            .ok_or_else(|| anyhow!("JavaScript response tests must be a JSON array"))?
            .iter()
            .map(|test| {
                let name = test["name"]
                    .as_str()
                    .ok_or_else(|| anyhow!("JavaScript response test names must be strings"))?;
                let passed = test["passed"]
                    .as_bool()
                    .ok_or_else(|| anyhow!("JavaScript response test results must be booleans"))?;
                Ok(crate::state::AssertionRecord {
                    line: 0,
                    expression: name.to_owned(),
                    passed,
                    elapsed_ms: 0,
                    message: test["message"].as_str().map(str::to_owned),
                    endpoint: None,
                    expected: None,
                    actual: None,
                    hint: None,
                })
            })
            .collect::<anyhow::Result<Vec<_>>>()?
    } else {
        Vec::new()
    };

    let global_vars = context
        .eval(Source::from_bytes("globalThis.__hookVars"))
        .map_err(|error| anyhow!("failed to read JavaScript hook globals: {error}"))?
        .to_json(&mut context)
        .map_err(|error| anyhow!("failed to convert JavaScript hook globals to JSON: {error}"))?
        .ok_or_else(|| anyhow!("JavaScript hook globals must be a JSON object"))?;
    *variables = serde_json::from_value(global_vars)
        .context("JavaScript hook globals must be a JSON object")?;

    let request_vars = context
        .eval(Source::from_bytes("globalThis.__requestVars"))
        .map_err(|error| anyhow!("failed to read JavaScript request variables: {error}"))?
        .to_json(&mut context)
        .map_err(|error| {
            anyhow!("failed to convert JavaScript request variables to JSON: {error}")
        })?
        .ok_or_else(|| anyhow!("JavaScript request variables must be a JSON object"))?;
    *request_variables = serde_json::from_value(request_vars)
        .context("JavaScript request variables must be a JSON object")?;

    let headers = context
        .eval(Source::from_bytes("globalThis.__globalHeaders"))
        .map_err(|error| anyhow!("failed to read JavaScript global headers: {error}"))?
        .to_json(&mut context)
        .map_err(|error| anyhow!("failed to convert JavaScript global headers to JSON: {error}"))?
        .ok_or_else(|| anyhow!("JavaScript global headers must be a JSON object"))?;
    *global_headers = serde_json::from_value(headers)
        .context("JavaScript global headers must be a JSON object")?;

    let logs = context
        .eval(Source::from_bytes("globalThis.__hookLogs"))
        .map_err(|error| anyhow!("failed to read JavaScript hook logs: {error}"))?
        .to_json(&mut context)
        .map_err(|error| anyhow!("failed to convert JavaScript hook logs to JSON: {error}"))?
        .ok_or_else(|| anyhow!("JavaScript hook logs must be a JSON array"))?;
    let logs = logs
        .as_array()
        .ok_or_else(|| anyhow!("JavaScript hook logs must be a JSON array"))?
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| anyhow!("JavaScript hook log values must be strings"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(HookEvaluation { logs, assertions })
}

fn await_promise(
    context: &mut Context,
    promise: JsPromise,
    operation: &str,
) -> anyhow::Result<boa_engine::JsValue> {
    let executor = context
        .downcast_job_executor::<SimpleJobExecutor>()
        .ok_or_else(|| anyhow!("JavaScript hook job executor is unavailable"))?;
    let cancellation = executor.get_cancellation_token();
    let timed_out = Arc::new(AtomicBool::new(false));
    let timer_timed_out = timed_out.clone();
    let (finish_timer, timer_finished) = mpsc::channel();
    let timer = std::thread::spawn(move || {
        if timer_finished.recv_timeout(HOOK_EXECUTION_TIMEOUT).is_err() {
            timer_timed_out.store(true, Ordering::Relaxed);
            cancellation.store(true, Ordering::Relaxed);
        }
    });
    let jobs_result = context.run_jobs();
    let _ = finish_timer.send(());
    let _ = timer.join();
    if timed_out.load(Ordering::Relaxed) {
        return Err(anyhow!(
            "{operation} timed out after {HOOK_EXECUTION_TIMEOUT:?}"
        ));
    }
    jobs_result.map_err(|error| anyhow!("{operation} failed: {error}"))?;
    match promise.state() {
        PromiseState::Fulfilled(value) => Ok(value),
        PromiseState::Rejected(error) => Err(anyhow!(
            "{operation} failed: {}",
            JsError::from_opaque(error)
        )),
        PromiseState::Pending => Err(anyhow!(
            "{operation} timed out after {HOOK_EXECUTION_TIMEOUT:?}"
        )),
    }
}

pub(crate) fn response_for_outcome(
    outcome: &crate::application::call::CallOutcome,
) -> Option<Value> {
    use crate::application::call::CallOutcome;

    match outcome {
        CallOutcome::Http(answer) => Some(response_value(
            i32::from(answer.status),
            answer.body.clone(),
            answer.raw_headers.clone(),
        )),
        CallOutcome::Grpc(answer) => Some(response_value(
            answer
                .status
                .as_ref()
                .and_then(|status| status.code)
                .unwrap_or(0),
            Value::Array(answer.messages.clone()),
            answer
                .headers
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
        )),
        CallOutcome::Failure(_) => None,
    }
}

pub(crate) fn response_value(
    status: i32,
    body: Value,
    raw_headers: Vec<(String, String)>,
) -> Value {
    let mut headers = HashMap::new();
    let mut header_values: HashMap<String, Vec<String>> = HashMap::new();
    for (name, value) in raw_headers {
        headers.entry(name.clone()).or_insert_with(|| value.clone());
        header_values
            .entry(name.to_ascii_lowercase())
            .or_default()
            .push(value);
    }
    let content_type = header_values
        .get("content-type")
        .and_then(|values| values.first())
        .map(String::as_str);
    let mime_type = content_type.map(|value| {
        value
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned()
    });
    let charset = content_type.and_then(|value| {
        value.split(';').skip(1).find_map(|parameter| {
            let (name, value) = parameter.split_once('=')?;
            name.trim()
                .eq_ignore_ascii_case("charset")
                .then(|| value.trim().trim_matches('"').to_owned())
        })
    });
    serde_json::json!({
        "status": status,
        "body": body,
        "headers": headers,
        "headerValues": header_values,
        "contentType": {
            "mimeType": mime_type,
            "charset": charset,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn evals_hook_source() {
        let mut variables = HashMap::new();
        let logs = evaluate_hook(
            "client.log('ran');",
            &mut variables,
            &mut HashMap::new(),
            None,
        )
        .unwrap();
        assert_eq!(logs, ["ran"]);
    }

    #[test]
    fn stores_global_values_as_json() {
        let mut variables = HashMap::new();
        evaluate_hook(
            "client.global.set('value', { nested: [1, true, null] });",
            &mut variables,
            &mut HashMap::new(),
            None,
        )
        .unwrap();
        assert_eq!(
            variables.get("value"),
            Some(&json!({"nested": [1, true, null]}))
        );
    }

    #[test]
    fn stores_request_local_values_without_promoting_them_to_globals() {
        let mut variables = HashMap::new();
        let mut request_variables = HashMap::new();
        evaluate_hook(
            "client.variables.set('local', 42); \
             client.global.set('copy', client.variables.get('local'));",
            &mut variables,
            &mut request_variables,
            None,
        )
        .unwrap();

        assert!(!variables.contains_key("local"));
        assert_eq!(variables.get("copy"), Some(&json!(42)));
        assert_eq!(request_variables.get("local"), Some(&json!(42)));
    }

    #[test]
    fn global_get_and_request_variable_alias_mutate_their_scopes() {
        let mut variables = HashMap::from([("token".to_string(), json!("abc"))]);
        let mut request_variables = HashMap::new();
        evaluate_hook(
            "client.global.set('copy', client.global.get('token')); \
             request.variables.set('id', 42);",
            &mut variables,
            &mut request_variables,
            None,
        )
        .unwrap();

        assert_eq!(variables.get("copy"), Some(&json!("abc")));
        assert_eq!(request_variables.get("id"), Some(&json!(42)));
    }

    #[test]
    fn hooks_read_file_and_environment_scopes_without_mutating_them() {
        let mut variables = HashMap::new();
        let mut request_variables = HashMap::new();
        let file_variables = HashMap::from([("fileValue".to_string(), json!("from-file"))]);
        let environment_variables =
            HashMap::from([("environmentValue".to_string(), json!("from-environment"))]);
        let mut global_headers = HashMap::new();
        evaluate_hook_with_scopes(
            "client.global.set('fileCopy', client.variables.file.get('fileValue')); \
             request.variables.set('environmentCopy', request.environment.get('environmentValue'));",
            &mut variables,
            &mut request_variables,
            &file_variables,
            &environment_variables,
            &mut global_headers,
            None,
        )
        .unwrap();

        assert_eq!(variables.get("fileCopy"), Some(&json!("from-file")));
        assert_eq!(
            request_variables.get("environmentCopy"),
            Some(&json!("from-environment"))
        );
        assert_eq!(file_variables["fileValue"], "from-file");
        assert_eq!(
            environment_variables["environmentValue"],
            "from-environment"
        );
    }

    #[test]
    fn exposes_http_response() {
        let response = response_value(
            201,
            json!({"created": true}),
            vec![("content-type".into(), "application/json".into())],
        );
        let mut variables = HashMap::new();
        evaluate_hook(
            "client.global.set('status', response.status); \
             client.global.set('body', response.body); \
             client.global.set('header', response.headers['content-type']); \
             response.body.created = false; \
             client.global.set('bodyReadOnly', response.body.created);",
            &mut variables,
            &mut HashMap::new(),
            Some(&response),
        )
        .unwrap();
        assert_eq!(variables.get("status"), Some(&json!(201)));
        assert_eq!(variables.get("body"), Some(&json!({"created": true})));
        assert_eq!(variables.get("header"), Some(&json!("application/json")));
        assert_eq!(variables.get("bodyReadOnly"), Some(&json!(true)));
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "Miri execution exceeds the JavaScript hook's real-time deadline"
    )]
    fn awaits_response_hooks_and_exposes_content_type_and_header_accessors() {
        let response = response_value(
            200,
            json!({"ok": true}),
            vec![
                (
                    "content-type".into(),
                    "application/json; charset=utf-8".into(),
                ),
                ("x-answer".into(), "42".into()),
                ("x-answer".into(), "43".into()),
            ],
        );
        let mut variables = HashMap::new();
        let mut request_variables = HashMap::new();
        let mut global_headers = HashMap::new();

        let evaluation = evaluate_hook_with_scopes(
            "await Promise.resolve(); \
             client.global.set('awaited', true); \
             client.test('response fields', async () => { \
               await Promise.resolve(); \
               client.assert(response.contentType.mimeType === 'application/json'); \
               client.assert(response.contentType.charset === 'utf-8'); \
               client.assert(response.headers.valueOf('X-Answer') === '42'); \
               client.assert(response.headers.valuesOf('X-Answer').join(',') === '42,43'); \
               client.assert(response.headers.valuesOf('missing').length === 0); \
             });",
            &mut variables,
            &mut request_variables,
            &HashMap::new(),
            &HashMap::new(),
            &mut global_headers,
            Some(&response),
        )
        .unwrap();

        assert_eq!(variables.get("awaited"), Some(&json!(true)));
        assert_eq!(evaluation.assertions.len(), 1);
        assert!(evaluation.assertions[0].passed);
    }

    #[test]
    fn rejects_response_hooks_that_never_settle_within_the_execution_limit() {
        let response = response_value(200, json!("ok"), Vec::new());
        let error = match evaluate_hook_with_scopes(
            "const repeat = () => Promise.resolve().then(repeat); repeat();",
            &mut HashMap::new(),
            &mut HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &mut HashMap::new(),
            Some(&response),
        ) {
            Ok(_) => panic!("pending response hook unexpectedly completed"),
            Err(error) => error,
        };

        assert!(error.to_string().contains("timed out"));
    }

    #[test]
    fn reports_rejected_async_response_hooks_as_script_failures() {
        let response = response_value(200, json!("ok"), Vec::new());
        let error = match evaluate_hook_with_scopes(
            "await Promise.reject(new Error('hook rejected'));",
            &mut HashMap::new(),
            &mut HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &mut HashMap::new(),
            Some(&response),
        ) {
            Ok(_) => panic!("rejected response hook unexpectedly completed"),
            Err(error) => error,
        };

        assert!(error.to_string().contains("hook rejected"));
    }

    #[test]
    fn exposes_grpc_response() {
        let response = response_value(
            0,
            json!([{"message": "hello"}]),
            vec![("content-type".into(), "application/grpc".into())],
        );
        let mut variables = HashMap::new();
        evaluate_hook(
            "client.global.set('status', response.status); \
             client.global.set('body', response.body);",
            &mut variables,
            &mut HashMap::new(),
            Some(&response),
        )
        .unwrap();
        assert_eq!(variables.get("status"), Some(&json!(0)));
        assert_eq!(variables.get("body"), Some(&json!([{"message": "hello"}])));
    }

    #[test]
    fn adapts_grpc_outcome_for_response_hooks() {
        use crate::application::call::{CallFailure, CallFailureKind, CallOutcome, GrpcCallResult};

        let outcome = CallOutcome::Grpc(GrpcCallResult {
            messages: vec![json!({"message": "hello"})],
            message_offsets_ms: Vec::new(),
            status: Some(CallFailure {
                kind: CallFailureKind::Protocol,
                code: Some(7),
                message: "permission denied".into(),
            }),
            headers: HashMap::from([("content-type".into(), "application/grpc".into())]),
            trailers: HashMap::new(),
            shape: Some("unary".into()),
            duration_ms: 1,
        });
        let response = response_for_outcome(&outcome).unwrap();
        let mut variables = HashMap::new();
        evaluate_hook(
            "client.global.set('status', response.status); \
             client.global.set('body', response.body); \
             client.global.set('header', response.headers['content-type']);",
            &mut variables,
            &mut HashMap::new(),
            Some(&response),
        )
        .unwrap();

        assert_eq!(variables.get("status"), Some(&json!(7)));
        assert_eq!(variables.get("body"), Some(&json!([{"message": "hello"}])));
        assert_eq!(variables.get("header"), Some(&json!("application/grpc")));
    }

    #[test]
    fn rejects_module_loading() {
        let mut variables = HashMap::new();
        assert!(
            evaluate_hook(
                "import fs from 'fs';",
                &mut variables,
                &mut HashMap::new(),
                None
            )
            .is_err()
        );
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "Miri executes the 100,000-iteration JavaScript loop too slowly"
    )]
    fn stops_at_loop_limit() {
        let mut variables = HashMap::new();
        assert!(
            evaluate_hook("while (true) {}", &mut variables, &mut HashMap::new(), None)
                .unwrap_err()
                .to_string()
                .contains("JavaScript hook failed")
        );
    }
}
