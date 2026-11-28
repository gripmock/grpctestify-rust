use crate::grpc::{GrpcClientConfig, RpcMode, WireProtocol};
use prost::Message;
use std::collections::HashMap;
use std::sync::LazyLock;
use tokio::sync::RwLock;
use tonic_reflection::pb::v1::{
    ServerReflectionRequest, ServerReflectionResponse, server_reflection_request::MessageRequest,
    server_reflection_response::MessageResponse,
};

const REFLECTION_SERVICE: &str = "grpc.reflection.v1.ServerReflection";
const REFLECTION_METHOD: &str = "ServerReflectionInfo";

type ServiceModes = HashMap<String, RpcMode>;

static MODE_CACHE: LazyLock<RwLock<HashMap<String, Option<ServiceModes>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

type CachedPool = Option<prost_reflect::DescriptorPool>;

static POOL_CACHE: LazyLock<RwLock<HashMap<String, CachedPool>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

pub(crate) async fn resolve_rpc_mode(
    config: &GrpcClientConfig,
    service_name: &str,
    method_name: &str,
) -> Option<RpcMode> {
    let key = format!("{}|{}", config.address, service_name);

    if let Some(cached) = MODE_CACHE.read().await.get(&key) {
        return cached.as_ref()?.get(method_name).copied();
    }

    let modes = fetch_service_modes(config, service_name).await;
    MODE_CACHE.write().await.insert(key, modes.clone());

    modes?.get(method_name).copied()
}

pub async fn clear_mode_cache() {
    MODE_CACHE.write().await.clear();
    POOL_CACHE.write().await.clear();
}

pub(crate) async fn pool_for(config: &GrpcClientConfig) -> anyhow::Result<CachedPool> {
    let key = format!("{}|{:?}", config.address, config.protocol);
    if let Some(cached) = POOL_CACHE.read().await.get(&key) {
        return Ok(cached.clone());
    }
    let pool = load_pool(config).await?;
    POOL_CACHE.write().await.insert(key, pool.clone());
    Ok(pool)
}

async fn ask(config: &GrpcClientConfig, message_request: MessageRequest) -> Option<Vec<u8>> {
    let request = ServerReflectionRequest {
        host: String::new(),
        message_request: Some(message_request),
    };

    let (content_type, body) = match config.protocol {
        WireProtocol::GrpcWeb => (
            "application/grpc-web+proto",
            crate::grpc::web::encode_grpc_web_frame(&request.encode_to_vec()),
        ),
        _ => (
            "application/connect+proto",
            crate::grpc::web::encode_connect_frame(&request.encode_to_vec()),
        ),
    };

    let (status, response_bytes, _headers) = crate::grpc::web::send_http_post(
        config,
        REFLECTION_SERVICE,
        REFLECTION_METHOD,
        content_type,
        &body,
    )
    .await
    .ok()?;

    if !status.is_success() {
        return None;
    }
    Some(response_bytes)
}

async fn fetch_service_modes(
    config: &GrpcClientConfig,
    service_name: &str,
) -> Option<ServiceModes> {
    let response_bytes = ask(
        config,
        MessageRequest::FileContainingSymbol(service_name.to_string()),
    )
    .await?;

    let modes = collect_modes(&response_bytes, service_name);
    if modes.is_empty() { None } else { Some(modes) }
}

pub(crate) fn services_in(response_bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    for payload in crate::grpc::web::data_frame_payloads(response_bytes) {
        let Ok(response) = ServerReflectionResponse::decode(payload.as_slice()) else {
            continue;
        };
        let Some(MessageResponse::ListServicesResponse(list)) = response.message_response else {
            continue;
        };
        for service in list.service {
            if service.name != "grpc.reflection.v1.ServerReflection"
                && service.name != "grpc.reflection.v1alpha.ServerReflection"
            {
                out.push(service.name);
            }
        }
    }
    out
}

pub(crate) fn files_in(response_bytes: &[u8]) -> Vec<(prost_types::FileDescriptorProto, Vec<u8>)> {
    let mut out = Vec::new();
    for payload in crate::grpc::web::data_frame_payloads(response_bytes) {
        let Ok(response) = ServerReflectionResponse::decode(payload.as_slice()) else {
            continue;
        };
        let Some(MessageResponse::FileDescriptorResponse(files)) = response.message_response else {
            continue;
        };
        for bytes in files.file_descriptor_proto {
            if let Ok(file) = prost_types::FileDescriptorProto::decode(bytes.as_slice()) {
                out.push((file, bytes));
            }
        }
    }
    out
}

pub(crate) async fn load_pool(config: &GrpcClientConfig) -> anyhow::Result<CachedPool> {
    let Some(listed) = ask(config, MessageRequest::ListServices(String::new())).await else {
        return Ok(None);
    };
    let seed = services_in(&listed);
    if seed.is_empty() {
        return Ok(None);
    }

    let mut pending = seed;
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut files: HashMap<String, Vec<u8>> = HashMap::new();

    while let Some(symbol) = pending.pop() {
        if !seen.insert(symbol.clone()) {
            continue;
        }
        let request = if symbol.ends_with(".proto") {
            MessageRequest::FileByFilename(symbol.clone())
        } else {
            MessageRequest::FileContainingSymbol(symbol.clone())
        };
        let Some(bytes) = ask(config, request).await else {
            continue;
        };
        for (file, raw_file) in files_in(&bytes) {
            let Some(name) = file.name.clone() else {
                continue;
            };
            if files.contains_key(&name) {
                continue;
            }
            for dependency in &file.dependency {
                if !seen.contains(dependency) {
                    pending.push(dependency.clone());
                }
            }
            files.insert(name, raw_file);
        }
    }

    pool_from_reflected_files(files)
}

fn pool_from_reflected_files(files: HashMap<String, Vec<u8>>) -> anyhow::Result<CachedPool> {
    if files.is_empty() {
        return Ok(None);
    }
    let mut files: Vec<_> = files.into_iter().collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut descriptor_set = Vec::new();
    for (_, file) in files {
        prost::encoding::encode_key(
            1,
            prost::encoding::WireType::LengthDelimited,
            &mut descriptor_set,
        );
        prost::encoding::encode_varint(file.len() as u64, &mut descriptor_set);
        descriptor_set.extend_from_slice(&file);
    }
    Ok(Some(
        apif_grpc_transport::tonic::descriptor::load_descriptor_set(&descriptor_set)?,
    ))
}

fn collect_modes(response_bytes: &[u8], service_name: &str) -> ServiceModes {
    let mut modes = ServiceModes::new();

    for payload in crate::grpc::web::data_frame_payloads(response_bytes) {
        let Ok(response) = ServerReflectionResponse::decode(payload.as_slice()) else {
            continue;
        };
        let Some(MessageResponse::FileDescriptorResponse(files)) = response.message_response else {
            continue;
        };

        for file in files.file_descriptor_proto {
            let Ok(file) = prost_types::FileDescriptorProto::decode(file.as_slice()) else {
                continue;
            };
            let package = file.package();

            for service in &file.service {
                let full_name = if package.is_empty() {
                    service.name().to_string()
                } else {
                    format!("{}.{}", package, service.name())
                };
                if full_name != service_name {
                    continue;
                }

                for method in &service.method {
                    modes.insert(
                        method.name().to_string(),
                        match (
                            method.client_streaming.unwrap_or(false),
                            method.server_streaming.unwrap_or(false),
                        ) {
                            (false, false) => RpcMode::Unary,
                            (true, false) => RpcMode::ClientStream,
                            (false, true) => RpcMode::ServerStream,
                            (true, true) => RpcMode::Bidi,
                        },
                    );
                }
            }
        }
    }

    modes
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost_types::{FileDescriptorProto, MethodDescriptorProto, ServiceDescriptorProto};
    use tonic_reflection::pb::v1::FileDescriptorResponse;

    fn method(name: &str, client: bool, server: bool) -> MethodDescriptorProto {
        MethodDescriptorProto {
            name: Some(name.to_string()),
            client_streaming: Some(client),
            server_streaming: Some(server),
            ..Default::default()
        }
    }

    fn response_bytes() -> Vec<u8> {
        let file = FileDescriptorProto {
            name: Some("service.proto".to_string()),
            package: Some("multiverse.v1".to_string()),
            service: vec![ServiceDescriptorProto {
                name: Some("MultiverseService".to_string()),
                method: vec![
                    method("Ping", false, false),
                    method("UploadData", true, false),
                    method("StreamData", false, true),
                    method("Chat", true, true),
                ],
                ..Default::default()
            }],
            ..Default::default()
        };
        let response = ServerReflectionResponse {
            message_response: Some(MessageResponse::FileDescriptorResponse(
                FileDescriptorResponse {
                    file_descriptor_proto: vec![file.encode_to_vec()],
                },
            )),
            ..Default::default()
        };

        crate::grpc::web::encode_connect_frame(&response.encode_to_vec())
    }

    #[test]
    fn files_in_retains_editions_fields_from_reflection_bytes() {
        let mut file = FileDescriptorProto {
            name: Some("editions.proto".to_string()),
            package: Some("editions".to_string()),
            syntax: Some("editions".to_string()),
            message_type: vec![prost_types::DescriptorProto {
                name: Some("Example".to_string()),
                field: vec![prost_types::FieldDescriptorProto {
                    name: Some("value".to_string()),
                    number: Some(1),
                    label: Some(prost_types::field_descriptor_proto::Label::Optional as i32),
                    r#type: Some(prost_types::field_descriptor_proto::Type::Int32 as i32),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        }
        .encode_to_vec();
        prost::encoding::encode_key(14, prost::encoding::WireType::Varint, &mut file);
        prost::encoding::encode_varint(1000, &mut file);
        let response = ServerReflectionResponse {
            message_response: Some(MessageResponse::FileDescriptorResponse(
                FileDescriptorResponse {
                    file_descriptor_proto: vec![file.clone()],
                },
            )),
            ..Default::default()
        };
        let framed = crate::grpc::web::encode_connect_frame(&response.encode_to_vec());

        let descriptors = files_in(&framed);

        assert_eq!(descriptors.len(), 1);
        assert_eq!(descriptors[0].0.syntax.as_deref(), Some("editions"));
        assert_eq!(descriptors[0].1, file);

        let pool = pool_from_reflected_files(HashMap::from([(
            "editions.proto".to_string(),
            descriptors[0].1.clone(),
        )]))
        .expect("normalize reflected Editions descriptor")
        .expect("reflected descriptor pool");
        assert!(
            pool.get_message_by_name("editions.Example")
                .expect("message")
                .get_field_by_name("value")
                .expect("field")
                .supports_presence()
        );
    }

    #[test]
    fn reflected_editions_with_unknown_go_features_are_rejected() {
        let mut file = FileDescriptorProto {
            name: Some("editions.proto".to_string()),
            syntax: Some("editions".to_string()),
            ..Default::default()
        }
        .encode_to_vec();
        let mut go_features = Vec::new();
        prost::encoding::encode_key(5, prost::encoding::WireType::Varint, &mut go_features);
        prost::encoding::encode_varint(1, &mut go_features);
        let mut features = Vec::new();
        prost::encoding::encode_key(
            1002,
            prost::encoding::WireType::LengthDelimited,
            &mut features,
        );
        prost::encoding::encode_varint(go_features.len() as u64, &mut features);
        features.extend(go_features);
        let mut options = Vec::new();
        prost::encoding::encode_key(50, prost::encoding::WireType::LengthDelimited, &mut options);
        prost::encoding::encode_varint(features.len() as u64, &mut options);
        options.extend(features);
        prost::encoding::encode_key(8, prost::encoding::WireType::LengthDelimited, &mut file);
        prost::encoding::encode_varint(options.len() as u64, &mut file);
        file.extend(options);
        prost::encoding::encode_key(14, prost::encoding::WireType::Varint, &mut file);
        prost::encoding::encode_varint(1000, &mut file);

        let error =
            pool_from_reflected_files(HashMap::from([("editions.proto".to_string(), file)]))
                .expect_err("unknown reflected Go features must fail instead of becoming no pool");

        assert!(
            format!("{error:#}").contains("Unsupported Go Editions feature field 5"),
            "{error:#}"
        );
    }

    #[test]
    fn collect_modes_reads_every_streaming_shape() {
        let modes = collect_modes(&response_bytes(), "multiverse.v1.MultiverseService");

        assert_eq!(modes.get("Ping"), Some(&RpcMode::Unary));
        assert_eq!(modes.get("UploadData"), Some(&RpcMode::ClientStream));
        assert_eq!(modes.get("StreamData"), Some(&RpcMode::ServerStream));
        assert_eq!(modes.get("Chat"), Some(&RpcMode::Bidi));
    }

    #[test]
    fn collect_modes_ignores_other_services() {
        assert!(collect_modes(&response_bytes(), "other.v1.OtherService").is_empty());
    }

    #[test]
    fn collect_modes_skips_the_end_of_stream_frame() {
        let mut body = response_bytes();
        body.extend_from_slice(&crate::grpc::web::encode_connect_frame_end());

        assert_eq!(
            collect_modes(&body, "multiverse.v1.MultiverseService").len(),
            4
        );
    }
}
