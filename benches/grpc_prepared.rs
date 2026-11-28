use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use grpctestify::bench::calibrate::{BytesCodec, CalibrationTarget};
use prost::Message;
use prost_reflect::{DynamicMessage, ReflectMessage, bytes::Bytes};
use serde_json::json;
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;
use tonic::client::Grpc;
use tonic::codegen::http::uri::PathAndQuery;
use tonic::transport::Endpoint;

struct PreparedCall {
    message: Arc<DynamicMessage>,
    bytes: Bytes,
}

fn bench_prepared_call(c: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|error| panic!("failed to build benchmark runtime: {error}"));
    let target = runtime
        .block_on(CalibrationTarget::spawn())
        .unwrap_or_else(|error| panic!("failed to start calibration target: {error}"));
    let descriptor = prost_types::Value::default().descriptor();

    let (mut dynamic_client, mut bytes_client) = runtime.block_on(async {
        let channel = Endpoint::from_shared(format!("http://{}", target.address()))
            .unwrap_or_else(|error| panic!("invalid calibration target address: {error}"))
            .connect()
            .await
            .unwrap_or_else(|error| panic!("failed to connect to calibration target: {error}"));
        (Grpc::new(channel.clone()), Grpc::new(channel))
    });
    let path = PathAndQuery::from_static("/bench.Service/Call");
    let mut group = c.benchmark_group("grpc/prepared_call_noop");
    for (name, string_len, expected_wire_len) in [
        ("26B", 24, 26),
        ("1KB", 1_021, 1_024),
        ("64KB", 65_532, 65_536),
    ] {
        let value = json!("x".repeat(string_len));
        let message = DynamicMessage::deserialize(descriptor.clone(), value.clone())
            .unwrap_or_else(|error| panic!("failed to prepare request: {error}"));
        let bytes = Bytes::from(message.encode_to_vec());
        assert_eq!(bytes.len(), expected_wire_len);
        let prepared = PreparedCall {
            message: Arc::new(message),
            bytes,
        };
        let decoded = DynamicMessage::decode(descriptor.clone(), prepared.bytes.as_ref())
            .unwrap_or_else(|error| panic!("failed to decode prepared request: {error}"));
        assert_eq!(decoded, *prepared.message);

        group.bench_function(BenchmarkId::new("json_to_dynamic_message", name), |b| {
            b.iter_custom(|iterations| {
                runtime.block_on(async {
                    let started = Instant::now();
                    for _ in 0..iterations {
                        dynamic_client
                            .ready()
                            .await
                            .unwrap_or_else(|error| panic!("benchmark client not ready: {error}"));
                        let request = DynamicMessage::deserialize(
                            descriptor.clone(),
                            black_box(value.clone()),
                        )
                        .unwrap_or_else(|error| {
                            panic!("failed to deserialize benchmark request: {error}")
                        });
                        let request = Bytes::from(request.encode_to_vec());
                        let response = dynamic_client
                            .unary(
                                tonic::Request::new(request),
                                path.clone(),
                                apif_grpc_transport::tonic::codec::BytesCodec::new(
                                    descriptor.clone(),
                                ),
                            )
                            .await
                            .unwrap_or_else(|error| panic!("dynamic-message RPC failed: {error}"));
                        black_box(response.into_inner());
                    }
                    started.elapsed()
                })
            });
        });
        group.bench_function(
            BenchmarkId::new("prepared_dynamic_message_clone", name),
            |b| {
                b.iter_custom(|iterations| {
                    runtime.block_on(async {
                        let started = Instant::now();
                        for _ in 0..iterations {
                            dynamic_client.ready().await.unwrap_or_else(|error| {
                                panic!("benchmark client not ready: {error}")
                            });
                            let message = prepared.message.as_ref().clone();
                            let bytes = Bytes::from(message.encode_to_vec());
                            let response = dynamic_client
                                .unary(
                                    tonic::Request::new(black_box(bytes)),
                                    path.clone(),
                                    apif_grpc_transport::tonic::codec::BytesCodec::new(
                                        descriptor.clone(),
                                    ),
                                )
                                .await
                                .unwrap_or_else(|error| {
                                    panic!("prepared-message RPC failed: {error}")
                                });
                            black_box(response.into_inner());
                        }
                        started.elapsed()
                    })
                });
            },
        );
        group.bench_function(BenchmarkId::new("prepared_protobuf_bytes", name), |b| {
            b.iter_custom(|iterations| {
                runtime.block_on(async {
                    let started = Instant::now();
                    for _ in 0..iterations {
                        bytes_client
                            .ready()
                            .await
                            .unwrap_or_else(|error| panic!("benchmark client not ready: {error}"));
                        let bytes = prepared.bytes.clone();
                        let response = bytes_client
                            .unary(
                                tonic::Request::new(black_box(bytes)),
                                path.clone(),
                                BytesCodec,
                            )
                            .await
                            .unwrap_or_else(|error| panic!("prepared-bytes RPC failed: {error}"));
                        black_box(response.into_inner());
                    }
                    started.elapsed()
                })
            });
        });
    }
    group.finish();
}

criterion_group!(benches, bench_prepared_call);
criterion_main!(benches);
