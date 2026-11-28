use serde_json::{Map, Value};
use std::collections::HashMap;

const CONTRACT_BASE: &str = "https://grpctestify.invalid/contracts/selected";

pub struct HttpExchange<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub request_headers: HashMap<String, String>,
    pub request_body: Option<&'a Value>,
    pub response_status: u16,
    pub response_headers: HashMap<String, String>,
    pub response_body: &'a Value,
}

#[derive(Debug)]
pub struct OpenApiContract {
    source: String,
    document: Value,
}

struct MatchedOperation<'a> {
    template: String,
    path_item: &'a Value,
    operation: &'a Value,
    path_values: HashMap<String, String>,
}

impl OpenApiContract {
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let contents = std::fs::read_to_string(path)
            .map_err(|error| format!("Cannot read OpenAPI document {}: {error}", path.display()))?;
        Self::from_str(&path.display().to_string(), &contents)
    }

    pub fn from_str(source: &str, contents: &str) -> Result<Self, String> {
        let document: Value = serde_json::from_str(contents)
            .or_else(|_| yaml_serde::from_str(contents))
            .map_err(|error| format!("Invalid OpenAPI document {source}: {error}"))?;
        let version = document
            .get("openapi")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !version.starts_with("3.1.") {
            return Err(format!(
                "OpenAPI document {source} must declare version 3.1.x, got '{version}'"
            ));
        }
        if !document.get("paths").is_some_and(Value::is_object) {
            return Err(format!(
                "OpenAPI document {source} must contain an object-valued paths field"
            ));
        }

        validate_local_references(&document, &document, source)?;
        Ok(Self {
            source: source.to_string(),
            document,
        })
    }

    pub fn validate_exchange(&self, exchange: &HttpExchange<'_>) -> Result<(), String> {
        let path = request_path(exchange.path);
        let matched = self.operation(exchange.method, path)?;
        let operation_name = format!(
            "{} {}",
            exchange.method.to_ascii_uppercase(),
            matched.template
        );

        self.validate_parameters(
            &operation_name,
            matched.path_item,
            matched.operation,
            &matched.path_values,
            exchange,
        )?;
        self.validate_request_body(&operation_name, matched.operation, exchange)?;
        self.validate_response(&operation_name, matched.operation, exchange)
    }

    fn operation<'a>(&'a self, method: &str, path: &str) -> Result<MatchedOperation<'a>, String> {
        let paths = self
            .document
            .get("paths")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                format!(
                    "OpenAPI document {} must contain an object-valued paths field",
                    self.source
                )
            })?;
        let matches = paths
            .iter()
            .filter_map(|(template, item)| {
                match_path(template, path).map(|params| (template.clone(), item, params))
            })
            .collect::<Vec<_>>();
        let most_specific = matches
            .iter()
            .map(|(template, _, _)| path_specificity(template))
            .max();
        let matches = matches
            .into_iter()
            .filter(|(template, _, _)| Some(path_specificity(template)) == most_specific)
            .collect::<Vec<_>>();
        let method = method.to_ascii_lowercase();
        if matches.len() > 1 {
            let paths = matches
                .iter()
                .map(|(template, _, _)| template.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "OpenAPI document {} has ambiguous operation mapping for {} {path}: {paths}",
                self.source,
                method.to_ascii_uppercase()
            ));
        }
        let Some((template, path_item, path_values)) = matches.into_iter().next() else {
            return Err(format!(
                "No OpenAPI operation in {} matches {} {path}",
                self.source,
                method.to_ascii_uppercase()
            ));
        };
        let path_item = self.resolve_object(path_item)?;
        let operation = path_item.get(&method).ok_or_else(|| {
            format!(
                "OpenAPI document {} has no {} operation for {template}",
                self.source,
                method.to_ascii_uppercase()
            )
        })?;
        Ok(MatchedOperation {
            template,
            path_item,
            operation,
            path_values,
        })
    }

    fn validate_parameters(
        &self,
        operation_name: &str,
        path_item: &Value,
        operation: &Value,
        path_values: &HashMap<String, String>,
        exchange: &HttpExchange<'_>,
    ) -> Result<(), String> {
        let mut parameters = HashMap::new();
        for parameter in path_item
            .get("parameters")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .chain(
                operation
                    .get("parameters")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten(),
            )
        {
            let parameter = self.resolve_object(parameter)?;
            let name = parameter
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let location = parameter
                .get("in")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if name.is_empty() || location.is_empty() {
                return Err(format!(
                    "OpenAPI document {} has a parameter without name or in for {operation_name}",
                    self.source
                ));
            }
            parameters.insert((name.to_string(), location.to_string()), parameter);
        }

        let query = query_values(exchange.path);
        for ((name, location), parameter) in parameters {
            let raw = match location.as_str() {
                "path" => path_values.get(&name).cloned(),
                "query" => query.get(&name).and_then(|values| values.last()).cloned(),
                "header" => header_value(&exchange.request_headers, &name).cloned(),
                "cookie" => cookie_value(&exchange.request_headers, &name),
                other => {
                    return Err(format!(
                        "OpenAPI parameter location '{other}' is unsupported for {operation_name}"
                    ));
                }
            };
            if raw.is_none() && parameter.get("required").and_then(Value::as_bool) == Some(true) {
                return Err(format!(
                    "{operation_name} is missing required {location} parameter '{name}'"
                ));
            }
            let Some(raw) = raw else {
                continue;
            };
            let schema = parameter.get("schema").ok_or_else(|| {
                format!("OpenAPI parameter '{name}' for {operation_name} has no schema")
            })?;
            let value_schema = self.resolve_object(schema)?;
            let value = parameter_value(&raw, value_schema).map_err(|error| {
                format!("{operation_name} parameter '{name}' is invalid: {error}")
            })?;
            self.validate_schema(
                schema,
                &value,
                &format!("{operation_name} parameter '{name}'"),
            )?;
        }
        Ok(())
    }

    fn validate_request_body(
        &self,
        operation_name: &str,
        operation: &Value,
        exchange: &HttpExchange<'_>,
    ) -> Result<(), String> {
        let Some(body) = operation.get("requestBody") else {
            return Ok(());
        };
        let body = self.resolve_object(body)?;
        let Some(instance) = exchange.request_body else {
            if body.get("required").and_then(Value::as_bool) == Some(true) {
                return Err(format!(
                    "{operation_name} is missing its required request body"
                ));
            }
            return Ok(());
        };
        let content = body
            .get("content")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                format!("OpenAPI request body for {operation_name} has no content schemas")
            })?;
        let schema = select_content_schema(
            content,
            header_value(&exchange.request_headers, "content-type").map(String::as_str),
        )
        .map_err(|error| format!("{operation_name} request body: {error}"))?;
        self.validate_schema(schema, instance, &format!("{operation_name} request body"))
    }

    fn validate_response(
        &self,
        operation_name: &str,
        operation: &Value,
        exchange: &HttpExchange<'_>,
    ) -> Result<(), String> {
        let responses = operation
            .get("responses")
            .and_then(Value::as_object)
            .ok_or_else(|| format!("OpenAPI operation {operation_name} has no responses object"))?;
        let status = exchange.response_status.to_string();
        let class_status = format!("{}XX", status.chars().next().unwrap_or('0'));
        let response = responses
            .get(&status)
            .or_else(|| responses.get(&class_status))
            .or_else(|| responses.get("default"))
            .ok_or_else(|| {
                format!("OpenAPI operation {operation_name} has no response for status {status}")
            })?;
        let response = self.resolve_object(response)?;
        let Some(content) = response.get("content").and_then(Value::as_object) else {
            return Ok(());
        };
        let schema = select_content_schema(
            content,
            header_value(&exchange.response_headers, "content-type").map(String::as_str),
        )
        .map_err(|error| format!("{operation_name} response body: {error}"))?;
        self.validate_schema(
            schema,
            exchange.response_body,
            &format!("{operation_name} response body"),
        )
    }

    fn resolve_object<'a>(&'a self, value: &'a Value) -> Result<&'a Value, String> {
        let Some(reference) = value.get("$ref").and_then(Value::as_str) else {
            return Ok(value);
        };
        let pointer = reference
            .strip_prefix(CONTRACT_BASE)
            .and_then(|reference| reference.strip_prefix('#'))
            .or_else(|| reference.strip_prefix('#'))
            .ok_or_else(|| {
                format!(
                    "OpenAPI document {} contains unsupported remote reference '{reference}'",
                    self.source
                )
            })?;
        self.document.pointer(pointer).ok_or_else(|| {
            format!(
                "OpenAPI document {} cannot resolve local reference '{reference}'",
                self.source
            )
        })
    }

    fn validate_schema(
        &self,
        schema: &Value,
        instance: &Value,
        location: &str,
    ) -> Result<(), String> {
        let mut schema = schema.clone();
        rewrite_schema_references(&mut schema, &self.source)?;
        let registry = jsonschema::Registry::new()
            .add(
                CONTRACT_BASE,
                jsonschema::Resource::from_contents(self.document.clone()),
            )
            .and_then(|registry| registry.prepare())
            .map_err(|error| {
                format!(
                    "OpenAPI document {} has an invalid reference registry: {error}",
                    self.source
                )
            })?;
        let validator = jsonschema::options()
            .offline()
            .with_registry(&registry)
            .build(&schema)
            .map_err(|error| {
                format!(
                    "OpenAPI document {} has an invalid schema at {location}: {error}",
                    self.source
                )
            })?;
        if let Some(error) = validator.iter_errors(instance).next() {
            return Err(format!(
                "{location} does not match its schema at {}: {error}",
                error.instance_path()
            ));
        }
        Ok(())
    }
}

fn validate_local_references(root: &Value, value: &Value, source: &str) -> Result<(), String> {
    match value {
        Value::Object(object) => {
            if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
                let pointer = reference.strip_prefix('#').ok_or_else(|| {
                    format!(
                        "OpenAPI document {source} contains unsupported remote reference '{reference}'"
                    )
                })?;
                if reference.len() > 1 && !reference.starts_with("#/") {
                    return Err(format!(
                        "OpenAPI document {source} has unsupported local reference '{reference}'"
                    ));
                }
                if root.pointer(pointer).is_none() {
                    return Err(format!(
                        "OpenAPI document {source} cannot resolve local reference '{reference}'"
                    ));
                }
            }
            for child in object.values() {
                validate_local_references(root, child, source)?;
            }
        }
        Value::Array(array) => {
            for child in array {
                validate_local_references(root, child, source)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn rewrite_schema_references(value: &mut Value, source: &str) -> Result<(), String> {
    match value {
        Value::Object(object) => {
            if let Some(reference) = object.get("$ref") {
                let reference = reference
                    .as_str()
                    .ok_or_else(|| format!("OpenAPI document {source} has a non-string $ref"))?;
                if !reference.starts_with('#') {
                    return Err(format!(
                        "OpenAPI document {source} contains unsupported remote reference '{reference}'"
                    ));
                }
                object.insert(
                    "$ref".to_string(),
                    Value::String(format!("{CONTRACT_BASE}{reference}")),
                );
            }
            for (key, child) in object.iter_mut() {
                if matches!(
                    key.as_str(),
                    "default" | "example" | "examples" | "enum" | "const"
                ) {
                    continue;
                }
                rewrite_schema_references(child, source)?;
            }
        }
        Value::Array(array) => {
            for child in array {
                rewrite_schema_references(child, source)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn request_path(path: &str) -> &str {
    let path = path.split_once("://").map_or(path, |(_, rest)| {
        rest.find('/').map_or("/", |index| &rest[index..])
    });
    path.split(['?', '#']).next().unwrap_or(path)
}

fn match_path(template: &str, path: &str) -> Option<HashMap<String, String>> {
    let template_segments = template.split('/').collect::<Vec<_>>();
    let path_segments = path.split('/').collect::<Vec<_>>();
    if template_segments.len() != path_segments.len() {
        return None;
    }
    let mut values = HashMap::new();
    for (template, actual) in template_segments.into_iter().zip(path_segments) {
        if let Some(name) = template
            .strip_prefix('{')
            .and_then(|value| value.strip_suffix('}'))
        {
            if actual.is_empty() {
                return None;
            }
            values.insert(name.to_string(), actual.to_string());
        } else if template != actual {
            return None;
        }
    }
    Some(values)
}

fn path_specificity(template: &str) -> usize {
    template
        .trim_matches('/')
        .split('/')
        .filter(|segment| !segment.starts_with('{'))
        .count()
}

fn query_values(path: &str) -> HashMap<String, Vec<String>> {
    let Some((_, query)) = path.split_once('?') else {
        return HashMap::new();
    };
    url::form_urlencoded::parse(query.split('#').next().unwrap_or_default().as_bytes()).fold(
        HashMap::new(),
        |mut values, (name, value)| {
            values
                .entry(name.into_owned())
                .or_default()
                .push(value.into_owned());
            values
        },
    )
}

fn header_value<'a>(headers: &'a HashMap<String, String>, name: &str) -> Option<&'a String> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value)
}

fn cookie_value(headers: &HashMap<String, String>, name: &str) -> Option<String> {
    header_value(headers, "cookie")?
        .split(';')
        .find_map(|cookie| {
            let (key, value) = cookie.trim().split_once('=')?;
            (key == name).then(|| value.to_string())
        })
}

fn parameter_value(raw: &str, schema: &Value) -> Result<Value, String> {
    match schema.get("type").and_then(Value::as_str) {
        Some("integer") => raw
            .parse::<i64>()
            .map(Value::from)
            .map_err(|_| format!("expected integer, got '{raw}'")),
        Some("number") => raw
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number)
            .ok_or_else(|| format!("expected number, got '{raw}'")),
        Some("boolean") => raw
            .parse::<bool>()
            .map(Value::Bool)
            .map_err(|_| format!("expected boolean, got '{raw}'")),
        Some("array" | "object") => {
            Err("array and object parameter serialization is not supported".to_string())
        }
        _ => Ok(Value::String(raw.to_string())),
    }
}

fn select_content_schema<'a>(
    content: &'a Map<String, Value>,
    content_type: Option<&str>,
) -> Result<&'a Value, String> {
    let content_type = content_type
        .and_then(|value| value.split(';').next())
        .map(str::trim)
        .ok_or_else(|| "the exchange is missing its content-type header".to_string())?;
    let schema = content
        .iter()
        .find(|(media_type, _)| media_type_matches(media_type, content_type))
        .map(|(_, media)| media.get("schema").unwrap_or(&Value::Null))
        .ok_or_else(|| format!("content type '{content_type}' is not declared"))?;
    if schema.is_null() {
        return Err(format!("content type '{content_type}' has no schema"));
    }
    Ok(schema)
}

fn media_type_matches(pattern: &str, actual: &str) -> bool {
    if pattern.eq_ignore_ascii_case(actual) || pattern == "*/*" {
        return true;
    }
    let Some((pattern_type, pattern_subtype)) = pattern.split_once('/') else {
        return false;
    };
    let Some((actual_type, actual_subtype)) = actual.split_once('/') else {
        return false;
    };
    (pattern_type == "*" || pattern_type.eq_ignore_ascii_case(actual_type))
        && (pattern_subtype == "*" || pattern_subtype.eq_ignore_ascii_case(actual_subtype))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::collections::HashMap;

    const CONTRACT: &str = r#"
openapi: 3.1.0
info:
  title: Items
  version: 1.0.0
paths:
  /v1/items/{id}:
    post:
      parameters:
        - name: id
          in: path
          required: true
          schema:
            type: integer
      requestBody:
        required: true
        content:
          application/json:
            schema:
              $ref: '#/components/schemas/ItemInput'
      responses:
        '201':
          description: created
          content:
            application/json:
              schema:
                $ref: '#/components/schemas/Item'
components:
  schemas:
    ItemInput:
      type: object
      required: [name]
      properties:
        name:
          type: string
    Item:
      type: object
      required: [id]
      properties:
        id:
          type: integer
"#;

    fn exchange<'a>(
        path: &'a str,
        request_body: &'a Value,
        status: u16,
        response_body: &'a Value,
    ) -> HttpExchange<'a> {
        HttpExchange {
            method: "POST",
            path,
            request_headers: HashMap::from([(
                "content-type".to_string(),
                "application/json".to_string(),
            )]),
            request_body: Some(request_body),
            response_status: status,
            response_headers: HashMap::from([(
                "content-type".to_string(),
                "application/json".to_string(),
            )]),
            response_body,
        }
    }

    #[test]
    fn a_valid_exchange_resolves_local_schema_references() {
        let contract = OpenApiContract::from_str("openapi.yaml", CONTRACT).expect("contract loads");
        let request = json!({"name": "Ada"});
        let response = json!({"id": 7});

        contract
            .validate_exchange(&exchange("/v1/items/7", &request, 201, &response))
            .expect("exchange matches contract");
    }

    #[test]
    fn component_request_bodies_can_be_referenced_locally() {
        let mut document: Value = yaml_serde::from_str(CONTRACT).unwrap();
        document["paths"]["/v1/items/{id}"]["post"]["requestBody"] =
            json!({"$ref": "#/components/requestBodies/ItemInput"});
        document["components"]["requestBodies"]["ItemInput"] = json!({
            "required": true,
            "content": {
                "application/json": {
                    "schema": {"$ref": "#/components/schemas/ItemInput"}
                }
            }
        });
        let contract = OpenApiContract::from_str("openapi.yaml", &document.to_string()).unwrap();
        let request = json!({"name": "Ada"});
        let response = json!({"id": 7});

        contract
            .validate_exchange(&exchange("/v1/items/7", &request, 201, &response))
            .expect("component request body resolves");
    }

    #[test]
    fn component_path_items_can_be_referenced_locally() {
        let mut document: Value = yaml_serde::from_str(CONTRACT).unwrap();
        let path_item = document["paths"]["/v1/items/{id}"].clone();
        document["components"]["pathItems"]["Item"] = path_item;
        document["paths"]["/v1/items/{id}"] = json!({"$ref": "#/components/pathItems/Item"});
        let contract = OpenApiContract::from_str("openapi.yaml", &document.to_string()).unwrap();
        let request = json!({"name": "Ada"});
        let response = json!({"id": 7});

        contract
            .validate_exchange(&exchange("/v1/items/7", &request, 201, &response))
            .expect("component path item resolves");
    }

    #[test]
    fn an_invalid_request_parameter_names_its_location() {
        let contract = OpenApiContract::from_str("openapi.yaml", CONTRACT).expect("contract loads");
        let request = json!({"name": "Ada"});
        let response = json!({"id": 7});

        let error = contract
            .validate_exchange(&exchange(
                "/v1/items/not-an-integer",
                &request,
                201,
                &response,
            ))
            .expect_err("path parameter must be an integer");

        assert!(error.contains("parameter 'id'"), "{error}");
    }

    #[test]
    fn invalid_request_and_response_bodies_name_their_json_paths() {
        let contract = OpenApiContract::from_str("openapi.yaml", CONTRACT).expect("contract loads");
        let request = json!({});
        let response = json!({"id": "wrong"});

        let error = contract
            .validate_exchange(&exchange("/v1/items/7", &request, 201, &response))
            .expect_err("request body is missing required name");
        assert!(error.contains("request body"), "{error}");

        let request = json!({"name": "Ada"});
        let error = contract
            .validate_exchange(&exchange("/v1/items/7", &request, 201, &response))
            .expect_err("response id must be an integer");
        assert!(error.contains("response body"), "{error}");
    }

    #[test]
    fn an_unmapped_response_status_has_an_operation_diagnostic() {
        let contract = OpenApiContract::from_str("openapi.yaml", CONTRACT).expect("contract loads");
        let request = json!({"name": "Ada"});
        let response = json!({"id": 7});

        let error = contract
            .validate_exchange(&exchange("/v1/items/7", &request, 202, &response))
            .expect_err("202 is not declared");

        assert!(error.contains("POST /v1/items/{id}"), "{error}");
        assert!(error.contains("202"), "{error}");
    }

    #[test]
    fn an_unmapped_path_is_reported() {
        let contract = OpenApiContract::from_str("openapi.yaml", CONTRACT).expect("contract loads");
        let request = json!({"name": "Ada"});
        let response = json!({"id": 7});

        let error = contract
            .validate_exchange(&exchange("/v1/other/7", &request, 201, &response))
            .expect_err("path does not match");

        assert!(error.contains("No OpenAPI operation"), "{error}");
    }

    #[test]
    fn remote_schema_references_are_rejected_without_fetching() {
        let contract = CONTRACT.replace(
            "'#/components/schemas/ItemInput'",
            "'https://schemas.example.test/item.json'",
        );

        let error = OpenApiContract::from_str("openapi.yaml", &contract)
            .expect_err("remote refs are outside the supported boundary");

        assert!(error.contains("remote reference"), "{error}");
    }

    #[test]
    fn an_unresolved_local_reference_names_the_document_and_pointer() {
        let contract = CONTRACT.replace(
            "'#/components/schemas/ItemInput'",
            "'#/components/schemas/Missing'",
        );
        let error = OpenApiContract::from_str("openapi.json", &contract)
            .expect_err("missing local pointer must fail");

        assert!(error.contains("openapi.json"), "{error}");
        assert!(error.contains("#/components/schemas/Missing"), "{error}");
    }

    #[test]
    fn a_json_openapi_document_loads() {
        let contract =
            serde_json::to_string(&yaml_serde::from_str::<Value>(CONTRACT).unwrap()).unwrap();

        assert!(OpenApiContract::from_str("openapi.json", &contract).is_ok());
    }

    #[test]
    fn a_static_path_takes_precedence_over_a_template_path() {
        let mut document: Value = yaml_serde::from_str(CONTRACT).unwrap();
        document["paths"]["/v1/items/special"] = json!({
            "get": {"responses": {"200": {"description": "fixed item"}}}
        });
        let contract = OpenApiContract::from_str("openapi.yaml", &document.to_string()).unwrap();

        let operation = contract
            .operation("GET", "/v1/items/special")
            .expect("static path maps");

        assert_eq!(operation.template, "/v1/items/special");
    }

    #[test]
    fn operation_paths_do_not_ignore_trailing_slashes() {
        assert!(match_path("/items/{id}", "/items/7").is_some());
        assert!(match_path("/items/{id}", "/items/7/").is_none());
    }
}
