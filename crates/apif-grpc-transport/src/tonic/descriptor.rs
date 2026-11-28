#![allow(clippy::unwrap_used, clippy::expect_used)]
#![allow(clippy::collapsible_if)]
use super::channel::create_channel;
use crate::config::GrpcClientConfig;
use anyhow::{Context, Result, anyhow};

fn new_pool_with_wkt() -> DescriptorPool {
    prost_types::FileDescriptorSet::default()
        .descriptor()
        .parent_pool()
        .clone()
}
use futures::StreamExt;
use prost::Message;
use prost_reflect::{DescriptorPool, ReflectMessage};
use prost_types::FileDescriptorProto;
use std::collections::{HashMap, HashSet};
use std::process::Command;
use std::sync::{Arc, LazyLock};
use tokio::sync::{Mutex as TokioMutex, RwLock};
use tonic::Request;
use tonic_reflection::pb::v1::ServerReflectionRequest;
use tonic_reflection::pb::v1::server_reflection_client::ServerReflectionClient;
use tonic_reflection::pb::v1::server_reflection_request::MessageRequest;

static DESCRIPTOR_CACHE: LazyLock<RwLock<HashMap<String, Arc<DescriptorPool>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

static DESCRIPTOR_LOAD_MUTEX: LazyLock<TokioMutex<()>> = LazyLock::new(|| TokioMutex::new(()));

pub async fn load_descriptors(config: &GrpcClientConfig) -> Result<Arc<DescriptorPool>> {
    if let Some(bytes) = config
        .proto_config
        .as_deref()
        .and_then(|cfg| cfg.descriptor_set_bytes.as_deref())
    {
        return Ok(Arc::new(load_descriptor_set(bytes)?));
    }
    let cache_key = build_cache_key(config);
    {
        let cache = DESCRIPTOR_CACHE.read().await;
        if let Some(pool) = cache.get(&cache_key) {
            tracing::debug!("descriptors: reusing cached pool for {}", config.address);
            return Ok(pool.clone());
        }
    }
    let _guard = DESCRIPTOR_LOAD_MUTEX.lock().await;
    {
        let cache = DESCRIPTOR_CACHE.read().await;
        if let Some(pool) = cache.get(&cache_key) {
            tracing::debug!("descriptors: reusing cached pool for {}", config.address);
            return Ok(pool.clone());
        }
    }
    let pool = match &config.proto_config {
        Some(cfg) if cfg.descriptor.is_some() => {
            let path = cfg.descriptor.as_ref().unwrap();
            tracing::debug!("descriptors: loading from descriptor file {path}");
            load_from_descriptor_file(path)?
        }
        Some(cfg) if !cfg.files.is_empty() => {
            tracing::debug!("descriptors: loading from proto files {:?}", cfg.files);
            load_from_proto_files(&cfg.files, &cfg.import_paths)?
        }
        Some(cfg) => {
            anyhow::bail!(
                "PROTO section names neither `files` nor `descriptor` (import_paths: {:?}); \
                 refusing to fall back to server reflection, which would silently ignore it",
                cfg.import_paths
            );
        }
        None => {
            tracing::debug!(
                "descriptors: loading via reflection from {}",
                config.address
            );
            load_via_reflection(config).await?
        }
    };
    let pool_arc = Arc::new(pool);
    DESCRIPTOR_CACHE
        .write()
        .await
        .insert(cache_key, pool_arc.clone());
    Ok(pool_arc)
}

pub async fn clear_descriptor_cache() {
    DESCRIPTOR_CACHE.write().await.clear();
}

fn build_cache_key(config: &GrpcClientConfig) -> String {
    match &config.proto_config {
        Some(cfg) if cfg.descriptor.is_some() => {
            let d = cfg.descriptor.as_ref().unwrap();
            match &config.target_service {
                Some(t) => format!("descriptor:{}::{}", d, t),
                None => format!("descriptor:{}", d),
            }
        }
        Some(cfg) if !cfg.files.is_empty() => {
            let fk = cfg.files.join(",");
            let ik = cfg.import_paths.join(",");
            match &config.target_service {
                Some(t) => format!("proto:{}:{}::{}", fk, ik, t),
                None => format!("proto:{}:{}", fk, ik),
            }
        }
        _ => match &config.target_service {
            Some(t) => format!("{}::{}", config.address, t),
            None => config.address.clone(),
        },
    }
}

fn load_from_descriptor_file(path: &str) -> Result<DescriptorPool> {
    let bytes =
        std::fs::read(path).with_context(|| format!("Failed to read descriptor file: {}", path))?;
    let set = super::editions::normalize_descriptor_set(&bytes)
        .with_context(|| format!("Failed to decode descriptor set: {}", path))?;
    if set.file.is_empty() {
        return Err(anyhow!("Descriptor file contains no descriptors: {}", path));
    }
    let mut pool = new_pool_with_wkt();
    pool.add_file_descriptor_set(set)
        .map_err(|_| anyhow!("Failed to create pool from descriptor file: {}", path))?;
    Ok(pool)
}

pub fn load_descriptor_set(bytes: &[u8]) -> Result<DescriptorPool> {
    let set = super::editions::normalize_descriptor_set(bytes)
        .context("Failed to decode inline descriptor set")?;
    if set.file.is_empty() {
        return Err(anyhow!("Inline descriptor set contains no descriptors"));
    }
    let mut pool = new_pool_with_wkt();
    pool.add_file_descriptor_set(set)
        .map_err(|e| anyhow!("Failed to create pool from inline descriptor set: {e}"))?;
    Ok(pool)
}

fn implied_import_paths(files: &[String]) -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    for file in files {
        let dir = std::path::Path::new(file)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let dir = if dir.is_empty() { ".".to_string() } else { dir };
        if !roots.contains(&dir) {
            roots.push(dir);
        }
    }
    roots
}

pub(crate) fn load_from_proto_files(
    files: &[String],
    import_paths: &[String],
) -> Result<DescriptorPool> {
    let assumed = implied_import_paths(files);
    let roots: &[String] = if import_paths.is_empty() {
        &assumed
    } else {
        import_paths
    };

    let bytes = compile_proto_files(files, roots).map_err(|error| {
        if import_paths.is_empty() {
            anyhow!(
                "Failed to compile proto files: {error} (looked in {}; name the root with `import_paths:` in the PROTO section)",
                roots.join(", ")
            )
        } else {
            anyhow!("Failed to compile proto files: {error}")
        }
    })?;
    let fds = super::editions::normalize_descriptor_set(&bytes)?;
    let mut pool = new_pool_with_wkt();
    pool.add_file_descriptor_set(fds)
        .map_err(|e| anyhow!("Failed to build pool from proto files: {}", e))?;
    Ok(pool)
}

fn compile_proto_files(files: &[String], roots: &[String]) -> Result<Vec<u8>> {
    let output_file = tempfile::Builder::new()
        .suffix(".descriptor_set")
        .tempfile()
        .context("Failed to create temporary descriptor set")?;
    let mut command = Command::new(
        protoc_bin_vendored::protoc_bin_path().context("Failed to locate bundled protoc")?,
    );
    command.arg(format!(
        "--descriptor_set_out={}",
        output_file.path().display()
    ));
    command.arg("--include_imports");
    command.arg(format!(
        "--proto_path={}",
        protoc_bin_vendored::include_path()
            .context("Failed to locate bundled protobuf includes")?
            .display()
    ));
    for root in roots {
        command.arg(format!("--proto_path={root}"));
    }
    command.args(files);
    let output = command.output().context("Failed to run bundled protoc")?;
    if !output.status.success() {
        anyhow::bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    std::fs::read(output_file.path()).context("Failed to read descriptor set")
}

fn reflection_failure(address: &str, status: &tonic::Status) -> anyhow::Error {
    let detail = {
        let mut source: Option<&(dyn std::error::Error + 'static)> =
            std::error::Error::source(status);
        let mut last = status.message().to_string();
        while let Some(err) = source {
            last = err.to_string();
            source = err.source();
        }
        last
    };

    match status.code() {
        tonic::Code::Unimplemented => anyhow!(
            "The server at {address} does not serve reflection. Start it with the reflection \
             service, or name `PROTO descriptor:` (or `PROTO files:`) in the file"
        ),
        tonic::Code::Unavailable | tonic::Code::Unknown => {
            anyhow!("Could not reach {address}: {detail}")
        }
        code => anyhow!("Reflection failed at {address}: {code:?} {detail}"),
    }
}

async fn list_services(
    client: &mut ServerReflectionClient<tonic::transport::Channel>,
    host: &str,
) -> Result<Vec<String>, tonic::Status> {
    let req = ServerReflectionRequest {
        host: host.to_string(),
        message_request: Some(MessageRequest::ListServices("".to_string())),
    };
    let stream = client
        .server_reflection_info(Request::new(futures::stream::iter(vec![req])))
        .await?;
    let mut stream = stream.into_inner();
    let mut out = Vec::new();
    match stream.next().await {
        Some(Ok(msg)) => {
            if let Some(tonic_reflection::pb::v1::server_reflection_response::MessageResponse::ListServicesResponse(resp)) = msg.message_response {
                for s in resp.service {
                    if s.name != "grpc.reflection.v1alpha.ServerReflection"
                        && s.name != "grpc.reflection.v1.ServerReflection"
                    {
                        out.push(s.name);
                    }
                }
            }
        }
        Some(Err(status)) => return Err(status),
        None => {}
    }
    Ok(out)
}

async fn fetch_descriptors(
    client: &mut ServerReflectionClient<tonic::transport::Channel>,
    host: &str,
    seed: Vec<String>,
) -> HashMap<String, Vec<u8>> {
    let mut files_to_process = seed;
    let mut fd_bytes = HashMap::new();
    let mut processed = HashSet::new();
    while let Some(sym) = files_to_process.pop() {
        if processed.contains(&sym) {
            continue;
        }
        let req = if sym.ends_with(".proto") {
            ServerReflectionRequest {
                host: host.to_string(),
                message_request: Some(MessageRequest::FileByFilename(sym.clone())),
            }
        } else {
            ServerReflectionRequest {
                host: host.to_string(),
                message_request: Some(MessageRequest::FileContainingSymbol(sym.clone())),
            }
        };
        let mut stream = match client
            .server_reflection_info(Request::new(futures::stream::iter(vec![req])))
            .await
        {
            Ok(s) => s.into_inner(),
            Err(_) => continue,
        };
        if let Some(Ok(msg)) = stream.next().await
            && let Some(tonic_reflection::pb::v1::server_reflection_response::MessageResponse::FileDescriptorResponse(resp)) = msg.message_response {
                for b in resp.file_descriptor_proto {
                    if let Ok(fd) = FileDescriptorProto::decode(b.as_slice()) {
                        if let Some(name) = &fd.name {
                            if processed.insert(name.clone()) {
                                let deps = fd.dependency.clone();
                                fd_bytes.insert(name.clone(), b);
                                for dep in &deps { if !processed.contains(dep) { files_to_process.push(dep.clone()); } }
                            }
                        }
                    }
            }
        }
    }
    fd_bytes
}

async fn load_via_reflection(config: &GrpcClientConfig) -> Result<DescriptorPool> {
    let channel = create_channel(config).await?;
    let mut client = ServerReflectionClient::new(channel);
    let host = config.address.clone();

    let seed = if let Some(target) = &config.target_service {
        vec![target.clone()]
    } else {
        list_services(&mut client, &host)
            .await
            .map_err(|status| reflection_failure(&config.address, &status))?
    };
    tracing::trace!("reflection: seed services {:?}", seed);

    let mut fd_bytes = fetch_descriptors(&mut client, &host, seed).await;

    if fd_bytes.is_empty() && config.target_service.is_some() {
        let all = list_services(&mut client, &host)
            .await
            .map_err(|status| reflection_failure(&config.address, &status))?;
        tracing::debug!(
            "reflection: targeted fetch for {:?} was empty, falling back to full service list {:?}",
            config.target_service,
            all
        );
        if !all.is_empty() {
            fd_bytes = fetch_descriptors(&mut client, &host, all).await;
        }
    }

    let mut files: Vec<_> = fd_bytes.into_iter().collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));

    tracing::debug!("reflection: fetched {} file descriptor(s)", files.len());
    if files.is_empty() {
        return Err(anyhow!(
            "The server at {} answered reflection with no files. Name `PROTO descriptor:` (or \
             `PROTO files:`) in the file to work without reflection",
            config.address
        ));
    }
    let mut bytes = Vec::new();
    for (_, file) in files {
        prost::encoding::encode_key(1, prost::encoding::WireType::LengthDelimited, &mut bytes);
        prost::encoding::encode_varint(file.len() as u64, &mut bytes);
        bytes.extend_from_slice(&file);
    }
    let set = super::editions::normalize_descriptor_set(&bytes)
        .context("Failed to normalize reflected descriptors")?;
    let mut pool = new_pool_with_wkt();
    pool.add_file_descriptor_set(set)
        .map_err(|e| anyhow!("Failed to build pool from reflected descriptors: {e}"))?;
    Ok(pool)
}

#[cfg(test)]
mod reflection_failure_tests {
    use super::reflection_failure;

    #[test]
    fn a_server_without_reflection_is_told_from_one_that_cannot_be_reached() {
        let unimplemented = reflection_failure(
            "localhost:4770",
            &tonic::Status::new(tonic::Code::Unimplemented, "unknown service"),
        )
        .to_string();
        assert!(
            unimplemented.contains("does not serve reflection"),
            "{unimplemented}"
        );
        assert!(
            unimplemented.contains("PROTO descriptor"),
            "{unimplemented}"
        );

        let unreachable = reflection_failure(
            "localhost:59999",
            &tonic::Status::from_error(Box::new(std::io::Error::new(
                std::io::ErrorKind::ConnectionRefused,
                "Connection refused (os error 61)",
            ))),
        )
        .to_string();
        assert!(
            unreachable.starts_with("Could not reach localhost:59999"),
            "{unreachable}"
        );
        assert!(unreachable.contains("Connection refused"), "{unreachable}");
    }

    #[test]
    fn any_other_code_keeps_its_own_words() {
        let other = reflection_failure(
            "localhost:4770",
            &tonic::Status::new(tonic::Code::PermissionDenied, "no"),
        )
        .to_string();
        assert!(other.contains("PermissionDenied"), "{other}");
        assert!(other.contains("localhost:4770"), "{other}");
    }
}

#[cfg(test)]
mod proto_source_tests {
    use crate::config::{GrpcClientConfig, ProtoConfig};

    fn config_with(proto: Option<ProtoConfig>) -> GrpcClientConfig {
        GrpcClientConfig {
            address: "127.0.0.1:1".to_string(),
            proto_config: proto.map(std::sync::Arc::new),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_proto_section_without_a_source_is_an_error_not_reflection() {
        let config = config_with(Some(ProtoConfig {
            files: Vec::new(),
            import_paths: vec!["proto".to_string()],
            descriptor: None,
            descriptor_set_bytes: None,
        }));
        let err = super::load_descriptors(&config)
            .await
            .expect_err("must not reach reflection");
        let msg = err.to_string();
        assert!(msg.contains("PROTO"), "{msg}");
        assert!(msg.contains("reflection"), "{msg}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proto_file_named_alone_compiles_from_its_own_folder() {
        let dir = std::env::temp_dir().join(format!("gctf-implied-root-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("hello.proto");
        std::fs::write(
            &file,
            "syntax = \"proto3\";\npackage hello;\nmessage Ping { string id = 1; }\n",
        )
        .unwrap();

        let pool = load_from_proto_files(&[file.to_string_lossy().to_string()], &[])
            .expect("a file names its own root");
        assert!(pool.get_message_by_name("hello.Ping").is_some());

        assert_eq!(
            implied_import_paths(&[
                "a/one.proto".into(),
                "a/two.proto".into(),
                "b/three.proto".into()
            ]),
            vec!["a".to_string(), "b".to_string()],
            "one root per folder, in the order the files name them",
        );
        assert_eq!(
            implied_import_paths(&["bare.proto".into()]),
            vec![".".to_string()]
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn imported_proto_descriptors_are_included_in_the_pool() {
        let dir = tempfile::tempdir().expect("tempdir");
        let common = dir.path().join("common.proto");
        let root = dir.path().join("root.proto");
        std::fs::write(
            &common,
            "edition = \"2023\";\npackage imported;\nmessage Shared { string name = 1; }\n",
        )
        .expect("write imported schema");
        std::fs::write(
            &root,
            "edition = \"2024\";\npackage root;\nimport \"common.proto\";\nmessage Request { imported.Shared shared = 1; }\n",
        )
        .expect("write root schema");

        let pool = load_from_proto_files(
            &[root.to_string_lossy().into_owned()],
            &[dir.path().to_string_lossy().into_owned()],
        )
        .expect("compile root schema and import");

        assert!(pool.get_message_by_name("imported.Shared").is_some());
        assert!(pool.get_message_by_name("root.Request").is_some());
    }

    #[tokio::test]
    async fn clearing_forgets_a_pool_a_restarted_server_no_longer_matches() {
        let pool = Arc::new(new_pool_with_wkt());
        DESCRIPTOR_CACHE
            .write()
            .await
            .insert("reflection:localhost:4770".to_string(), pool);
        assert!(!DESCRIPTOR_CACHE.read().await.is_empty());

        clear_descriptor_cache().await;

        assert!(
            DESCRIPTOR_CACHE.read().await.is_empty(),
            "a workbench that outlives the target must be able to forget its schema"
        );
    }

    #[test]
    fn pool_includes_well_known_types() {
        let pool = new_pool_with_wkt();

        assert!(
            pool.get_message_by_name("google.protobuf.StringValue")
                .is_some(),
            "StringValue should be in pool"
        );
        assert!(
            pool.get_message_by_name("google.protobuf.Timestamp")
                .is_some(),
            "Timestamp should be in pool"
        );
        assert!(
            pool.get_message_by_name("google.protobuf.Duration")
                .is_some(),
            "Duration should be in pool"
        );
        assert!(
            pool.get_message_by_name("google.protobuf.Any").is_some(),
            "Any should be in pool"
        );

        let any_desc = pool.get_message_by_name("google.protobuf.Any").unwrap();
        let json =
            r#"{"@type": "type.googleapis.com/google.protobuf.StringValue", "value": "test"}"#;
        let msg = prost_reflect::DynamicMessage::deserialize(
            any_desc.clone(),
            &mut serde_json::Deserializer::from_str(json),
        );
        assert!(
            msg.is_ok(),
            "Any with @type should deserialize: {:?}",
            msg.err()
        );
    }
}

#[cfg(test)]
mod editions_tests {
    use super::{compile_proto_files, load_from_descriptor_file, load_from_proto_files};
    use crate::config::GrpcClientConfig;

    fn pool_from_source(source: &str) -> anyhow::Result<prost_reflect::DescriptorPool> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("editions.proto");
        std::fs::write(&path, source)?;
        load_from_proto_files(
            &[path.to_string_lossy().into_owned()],
            &[dir.path().to_string_lossy().into_owned()],
        )
    }

    #[test]
    fn editions_2023_and_2024_default_to_explicit_scalar_presence() {
        for edition in ["2023", "2024"] {
            let source = format!(
                "edition = \"{edition}\";\npackage editions;\nmessage Example {{ int32 value = 1; }}\n"
            );
            let pool = pool_from_source(&source).expect("compile Editions schema");
            let field = pool
                .get_message_by_name("editions.Example")
                .expect("message")
                .get_field_by_name("value")
                .expect("field");

            assert!(field.supports_presence(), "edition {edition}");
        }
    }

    #[test]
    fn compile_time_editions_features_do_not_reject_wire_compatible_schemas() {
        let pool = pool_from_source(
            "edition = \"2024\";\npackage editions;\noption features.enforce_naming_style = STYLE2024;\noption features.default_symbol_visibility = EXPORT_TOP_LEVEL;\nmessage Example { int32 value = 1; }\n",
        )
        .expect("compile-time features do not change protobuf wire semantics");

        assert!(
            pool.get_message_by_name("editions.Example")
                .expect("message")
                .get_field_by_name("value")
                .expect("field")
                .supports_presence()
        );
    }

    #[test]
    fn edition_field_presence_override_is_applied() {
        let pool = pool_from_source(
            "edition = \"2023\";\npackage editions;\nmessage Example {\n  int32 implicit = 1 [features.field_presence = IMPLICIT];\n  int32 explicit = 2 [features.field_presence = EXPLICIT];\n}\n",
        )
        .expect("compile Editions schema");
        let message = pool
            .get_message_by_name("editions.Example")
            .expect("message");

        assert!(
            !message
                .get_field_by_name("implicit")
                .expect("implicit field")
                .supports_presence()
        );
        assert!(
            message
                .get_field_by_name("explicit")
                .expect("explicit field")
                .supports_presence()
        );
    }

    #[test]
    fn descriptor_set_preserves_edition_presence_semantics() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("editions.proto");
        std::fs::write(
            &source,
            "edition = \"2024\";\npackage editions;\nmessage Example { int32 value = 1 [features.field_presence = IMPLICIT]; int32 explicit = 2; }\n",
        )
        .expect("write schema");
        let descriptor_set = compile_proto_files(
            &[source.to_string_lossy().into_owned()],
            &[dir.path().to_string_lossy().into_owned()],
        )
        .expect("compile Editions schema");
        let path = dir.path().join("editions.pb");
        std::fs::write(&path, descriptor_set).expect("write descriptor set");

        let pool = load_from_descriptor_file(&path.to_string_lossy()).expect("load descriptor set");
        let message = pool
            .get_message_by_name("editions.Example")
            .expect("message");
        assert!(
            !message
                .get_field_by_name("value")
                .expect("implicit field")
                .supports_presence()
        );
        assert!(
            message
                .get_field_by_name("explicit")
                .expect("explicit field")
                .supports_presence()
        );
    }

    #[test]
    fn inline_descriptor_set_preserves_edition_feature_overrides() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("editions.proto");
        std::fs::write(
            &source,
            "edition = \"2023\";\npackage editions;\nmessage Example { int32 value = 1 [features.field_presence = IMPLICIT]; }\n",
        )
        .expect("write schema");
        let descriptor_set = compile_proto_files(
            &[source.to_string_lossy().into_owned()],
            &[dir.path().to_string_lossy().into_owned()],
        )
        .expect("compile Editions schema");

        let pool = super::load_descriptor_set(&descriptor_set).expect("load inline descriptor set");
        assert!(
            !pool
                .get_message_by_name("editions.Example")
                .expect("message")
                .get_field_by_name("value")
                .expect("implicit field")
                .supports_presence()
        );
    }

    #[tokio::test]
    async fn reflection_retains_editions_presence_semantics() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("editions.proto");
        std::fs::write(
            &source,
            "edition = \"2024\";\npackage editions;\nmessage Example { int32 value = 1; }\nservice Service { rpc Call(Example) returns (Example); }\n",
        )
        .expect("write schema");
        let descriptor_set = compile_proto_files(
            &[source.to_string_lossy().into_owned()],
            &[dir.path().to_string_lossy().into_owned()],
        )
        .expect("compile Editions schema");
        let reflection = tonic_reflection::server::Builder::configure()
            .register_encoded_file_descriptor_set(&descriptor_set)
            .build_v1()
            .expect("build reflection service");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind reflection server");
        let address = listener.local_addr().expect("reflection server address");
        drop(listener);
        let server = tokio::spawn(async move {
            tonic::transport::Server::builder()
                .add_service(reflection)
                .serve(address)
                .await
                .expect("serve reflection");
        });
        let config = GrpcClientConfig {
            address: address.to_string(),
            target_service: Some("editions.Service".to_string()),
            timeout_seconds: 5,
            ..Default::default()
        };

        let pool = super::load_descriptors(&config)
            .await
            .expect("load reflected Editions descriptors");

        assert!(
            pool.get_message_by_name("editions.Example")
                .expect("message")
                .get_field_by_name("value")
                .expect("field")
                .supports_presence()
        );
        server.abort();
    }

    #[test]
    fn unsupported_edition_feature_is_rejected_with_its_name() {
        let error = pool_from_source(
            "edition = \"2023\";\npackage editions;\nmessage Child {}\nmessage Example {\n  Child child = 1 [features.message_encoding = DELIMITED];\n}\n",
        )
        .expect_err("unsupported feature semantics must be rejected");

        assert!(error.to_string().contains("message_encoding"), "{error:#}");
    }

    #[test]
    fn closed_enum_feature_is_rejected() {
        let error = pool_from_source(
            "edition = \"2023\";\npackage editions;\nenum State { option features.enum_type = CLOSED; UNKNOWN = 0; }\nmessage Example { State state = 1; }\n",
        )
        .expect_err("closed enum semantics must be rejected");

        assert!(error.to_string().contains("enum_type"), "{error:#}");
    }

    #[test]
    fn expanded_repeated_encoding_is_applied_to_the_compatibility_descriptor() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("editions.proto");
        std::fs::write(
            &source,
            "edition = \"2023\";\npackage editions;\nmessage Example { repeated int32 values = 1 [features.repeated_field_encoding = EXPANDED]; }\n",
        )
        .expect("write schema");
        let bytes = compile_proto_files(
            &[source.to_string_lossy().into_owned()],
            &[dir.path().to_string_lossy().into_owned()],
        )
        .expect("compile Editions schema");

        let set = super::super::editions::normalize_descriptor_set(&bytes)
            .expect("normalize Editions descriptor set");
        let file = set
            .file
            .iter()
            .find(|file| file.package.as_deref() == Some("editions"))
            .expect("schema file");
        let field = &file.message_type[0].field[0];

        assert_eq!(
            field.options.as_ref().and_then(|options| options.packed),
            Some(false)
        );
    }

    #[test]
    fn utf8_validation_none_is_rejected() {
        let error = pool_from_source(
            "edition = \"2023\";\npackage editions;\nmessage Example { string value = 1 [features.utf8_validation = NONE]; }\n",
        )
        .expect_err("unvalidated UTF-8 strings are unsupported");

        assert!(error.to_string().contains("utf8_validation"), "{error:#}");
    }
}
