#![allow(clippy::unwrap_used, clippy::expect_used)] // test/bench code

use apif_grpc_transport::config::{ProtoConfig, TlsConfig};
use criterion::{Criterion, criterion_group, criterion_main};
use prost_reflect::{DynamicMessage, ReflectMessage};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::hint::black_box;
use std::sync::Arc;

fn request_fixture() -> Value {
    let fields: Vec<_> = (0..32)
        .map(|i| {
            json!({
                "name": format!("field_{i}"),
                "number": i + 1,
                "label": "LABEL_OPTIONAL",
                "type": "TYPE_MESSAGE",
                "typeName": ".benchmark.Nested",
                "extendee": ".benchmark.Message",
                "defaultValue": "",
                "oneofIndex": i,
                "jsonName": format!("field{i}"),
                "proto3Optional": false
            })
        })
        .collect();
    let messages: Vec<_> = (0..16)
        .map(|i| {
            json!({
                "name": format!("Message{i}"),
                "field": fields
            })
        })
        .collect();
    json!({
        "name": "benchmark.proto",
        "package": "benchmark",
        "messageType": messages
    })
}

fn bench_transform(c: &mut Criterion) {
    let descriptor = prost_types::FileDescriptorProto::default().descriptor();
    let input = request_fixture();
    let mut baseline_output = input.clone();
    let mut current_output = input.clone();
    apif_grpc_transport::tonic::client::bench_transform_baseline(&mut baseline_output, &descriptor);
    apif_grpc_transport::tonic::client::bench_transform_current(&mut current_output, &descriptor);
    assert_eq!(baseline_output, current_output);
    let mut group = c.benchmark_group("grpc/request_json_transform");
    group.bench_function("baseline_cloned_keys", |b| {
        b.iter_batched_ref(
            || input.clone(),
            |mut value| {
                apif_grpc_transport::tonic::client::bench_transform_baseline(
                    black_box(&mut value),
                    black_box(&descriptor),
                );
                black_box(value);
            },
            criterion::BatchSize::SmallInput,
        );
    });
    group.bench_function("current_iter_mut", |b| {
        b.iter_batched_ref(
            || input.clone(),
            |mut value| {
                apif_grpc_transport::tonic::client::bench_transform_current(
                    black_box(&mut value),
                    black_box(&descriptor),
                );
                black_box(value);
            },
            criterion::BatchSize::SmallInput,
        );
    });
    group.finish();
}

fn bench_grpc_config_shared_fields(c: &mut Criterion) {
    let tls = TlsConfig {
        ca_cert_path: Some("certificates/roots.pem".to_string()),
        client_cert_path: Some("certificates/client.pem".to_string()),
        client_key_path: Some("certificates/client-key.pem".to_string()),
        server_name: Some("api.internal.example".to_string()),
        insecure_skip_verify: false,
    };
    let proto = ProtoConfig {
        files: (0..16)
            .map(|i| format!("proto/service_{i}.proto"))
            .collect(),
        import_paths: (0..8).map(|i| format!("proto/imports/{i}")).collect(),
        descriptor: None,
        descriptor_set_bytes: None,
    };
    let metadata: HashMap<_, _> = (0..16)
        .map(|i| (format!("x-test-header-{i}"), format!("value-{i}")))
        .collect();
    let shared = (
        Some(Arc::new(tls.clone())),
        Some(Arc::new(proto.clone())),
        Some(Arc::new(metadata.clone())),
    );
    let mut group = c.benchmark_group("grpc/config_field_clone");
    group.bench_function("owned_fields", |b| {
        b.iter(|| {
            black_box((
                Some(tls.clone()),
                Some(proto.clone()),
                Some(metadata.clone()),
            ))
        });
    });
    group.bench_function("arc_fields", |b| {
        b.iter(|| black_box(shared.clone()));
    });
    group.finish();
}

fn bench_method_path(c: &mut Criterion) {
    let service = "example.v1.InventoryService";
    let method = "GetInventoryItem";
    assert_eq!(
        apif_grpc_transport::tonic::client::bench_method_path_baseline(service, method).unwrap(),
        apif_grpc_transport::tonic::client::bench_method_path_current(service, method).unwrap(),
    );
    let mut group = c.benchmark_group("grpc/method_path");
    group.bench_function("uri_parse_and_extract", |b| {
        b.iter(|| {
            black_box(
                apif_grpc_transport::tonic::client::bench_method_path_baseline(
                    black_box(service),
                    black_box(method),
                )
                .unwrap(),
            )
        });
    });
    group.bench_function("path_and_query_parse", |b| {
        b.iter(|| {
            black_box(
                apif_grpc_transport::tonic::client::bench_method_path_current(
                    black_box(service),
                    black_box(method),
                )
                .unwrap(),
            )
        });
    });
    group.finish();
}

fn bench_static_message_skeleton(c: &mut Criterion) {
    let descriptor = prost_types::Timestamp::default().descriptor();
    let input = json!("2024-06-15T10:30:00Z");
    let skeleton = DynamicMessage::deserialize(descriptor.clone(), input.clone()).unwrap();
    let decoded = DynamicMessage::deserialize(descriptor.clone(), input.clone()).unwrap();
    assert_eq!(decoded, skeleton);

    let mut group = c.benchmark_group("grpc/static_message_skeleton");
    group.bench_function("deserialize_json_each_time", |b| {
        b.iter(|| {
            black_box(
                DynamicMessage::deserialize(
                    black_box(descriptor.clone()),
                    black_box(input.clone()),
                )
                .unwrap(),
            )
        });
    });
    group.bench_function("clone_prebuilt_skeleton", |b| {
        b.iter(|| black_box(skeleton.clone()));
    });
    group.finish();

    let descriptor = prost_types::FileDescriptorProto::default().descriptor();
    let input = request_fixture();
    let skeleton = DynamicMessage::deserialize(descriptor.clone(), input.clone()).unwrap();
    let decoded = DynamicMessage::deserialize(descriptor.clone(), input.clone()).unwrap();
    assert_eq!(decoded, skeleton);

    let mut group = c.benchmark_group("grpc/nested_message_skeleton");
    group.bench_function("deserialize_json_each_time", |b| {
        b.iter(|| {
            black_box(
                DynamicMessage::deserialize(
                    black_box(descriptor.clone()),
                    black_box(input.clone()),
                )
                .unwrap(),
            )
        });
    });
    group.bench_function("clone_prebuilt_skeleton", |b| {
        b.iter(|| black_box(skeleton.clone()));
    });
    group.finish();
}

criterion_group!(
    benches,
    bench_transform,
    bench_grpc_config_shared_fields,
    bench_method_path,
    bench_static_message_skeleton
);
criterion_main!(benches);
