use anyhow::{Context, Result};
use std::net::SocketAddr;
use tokio::io::{AsyncBufReadExt, AsyncReadExt};
use tokio::process::{Child, ChildStdin, Command};
use tonic::Status;
use tonic::codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder};

const CHILD_MODE: &str = "--internal-calibration-target";

#[cfg(feature = "bench-bytes")]
use prost_reflect::bytes::{Buf, BufMut, Bytes};

#[derive(Clone, Copy, Default)]
struct NoopCodec;

impl Codec for NoopCodec {
    type Encode = ();
    type Decode = ();
    type Encoder = NoopCodec;
    type Decoder = NoopCodec;

    fn encoder(&mut self) -> Self::Encoder {
        *self
    }

    fn decoder(&mut self) -> Self::Decoder {
        *self
    }
}

impl Encoder for NoopCodec {
    type Item = ();
    type Error = Status;

    fn encode(&mut self, _item: Self::Item, _dst: &mut EncodeBuf<'_>) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl Decoder for NoopCodec {
    type Item = ();
    type Error = Status;

    fn decode(&mut self, src: &mut DecodeBuf<'_>) -> Result<Option<Self::Item>, Self::Error> {
        use prost_reflect::bytes::Buf;
        src.advance(src.remaining());
        Ok(Some(()))
    }
}

#[derive(Clone, Copy)]
struct NoopService;

type NoopStream = std::pin::Pin<Box<dyn tokio_stream::Stream<Item = Result<(), Status>> + Send>>;

impl tonic::server::StreamingService<()> for NoopService {
    type Response = ();
    type ResponseStream = NoopStream;
    type Future = std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<tonic::Response<NoopStream>, Status>> + Send>,
    >;

    fn call(&mut self, request: tonic::Request<tonic::Streaming<()>>) -> Self::Future {
        Box::pin(async move {
            let mut inbound = request.into_inner();
            let mut received = 0usize;
            while inbound.message().await?.is_some() {
                received += 1;
            }
            let replies = received.max(1);
            let stream: NoopStream = Box::pin(tokio_stream::iter((0..replies).map(|_| Ok(()))));
            Ok(tonic::Response::new(stream))
        })
    }
}

async fn answer(request: axum::extract::Request) -> axum::response::Response {
    tonic::server::Grpc::new(NoopCodec)
        .streaming(NoopService, request)
        .await
        .map(axum::body::Body::new)
}

pub struct CalibrationTarget {
    address: String,
    task: tokio::task::JoinHandle<()>,
}

impl CalibrationTarget {
    #[must_use]
    pub fn address(&self) -> &str {
        &self.address
    }

    pub async fn spawn() -> Result<Self> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .context("failed to bind the calibration target")?;
        let local: SocketAddr = listener
            .local_addr()
            .context("failed to read the calibration target's address")?;
        let router = axum::Router::new().fallback(answer);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(Self {
            address: local.to_string(),
            task,
        })
    }
}

impl Drop for CalibrationTarget {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub struct CalibrationProcess {
    address: String,
    child: Child,
    stdin: Option<ChildStdin>,
}

impl CalibrationProcess {
    #[must_use]
    pub fn address(&self) -> &str {
        &self.address
    }

    pub async fn spawn() -> Result<Self> {
        let mut child =
            Command::new(std::env::current_exe().context("failed to locate CLI executable")?)
                .arg(CHILD_MODE)
                .env("TOKIO_WORKER_THREADS", "1")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .context("failed to start the calibration target process")?;
        let stdin = child
            .stdin
            .take()
            .context("calibration child has no stdin")?;
        let stdout = child
            .stdout
            .take()
            .context("calibration child has no stdout")?;
        let mut output = tokio::io::BufReader::new(stdout);
        let mut address = String::new();
        if output.read_line(&mut address).await? == 0 {
            let status = child
                .wait()
                .await
                .context("failed to wait for calibration child")?;
            anyhow::bail!("calibration child exited before readiness (status: {status})");
        }
        let address = address.trim().to_owned();
        address
            .parse::<SocketAddr>()
            .context("calibration child returned an invalid address")?;
        Ok(Self {
            address,
            child,
            stdin: Some(stdin),
        })
    }

    pub async fn shutdown(mut self) -> Result<()> {
        self.stdin.take();
        let status = self
            .child
            .wait()
            .await
            .context("failed to stop calibration target")?;
        if !status.success() {
            anyhow::bail!("calibration target exited with status {status}");
        }
        Ok(())
    }
}

pub async fn run_child() -> Result<()> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .context("failed to bind the calibration target")?;
    let address = listener
        .local_addr()
        .context("failed to read the calibration target's address")?;
    println!("{address}");
    use std::io::Write;
    std::io::stdout().flush()?;

    let router = axum::Router::new().fallback(answer);
    tokio::select! {
        result = axum::serve(listener, router) => {
            result.context("calibration target server failed")
        }
        result = async {
            let mut byte = [0];
            tokio::io::stdin().read(&mut byte).await
        } => {
            result.context("failed to read calibration target shutdown signal")?;
            Ok(())
        }
    }
}

#[cfg(feature = "bench-bytes")]
#[derive(Clone, Copy)]
pub struct BytesCodec;

#[cfg(feature = "bench-bytes")]
impl Codec for BytesCodec {
    type Encode = Bytes;
    type Decode = Bytes;
    type Encoder = Self;
    type Decoder = Self;

    fn encoder(&mut self) -> Self::Encoder {
        *self
    }

    fn decoder(&mut self) -> Self::Decoder {
        *self
    }
}

#[cfg(feature = "bench-bytes")]
impl Encoder for BytesCodec {
    type Item = Bytes;
    type Error = Status;

    fn encode(&mut self, item: Self::Item, dst: &mut EncodeBuf<'_>) -> Result<(), Self::Error> {
        dst.put_slice(&item);
        Ok(())
    }
}

#[cfg(feature = "bench-bytes")]
impl Decoder for BytesCodec {
    type Item = Bytes;
    type Error = Status;

    fn decode(&mut self, src: &mut DecodeBuf<'_>) -> Result<Option<Self::Item>, Self::Error> {
        Ok(Some(src.copy_to_bytes(src.remaining())))
    }
}

#[cfg(all(test, feature = "bench-bytes"))]
mod tests {
    use super::CalibrationTarget;
    use crate::bench::calibrate::BytesCodec;
    use prost_reflect::bytes::Bytes;
    use tonic::codegen::http::uri::PathAndQuery;
    use tonic::transport::Endpoint;

    #[tokio::test]
    #[cfg_attr(miri, ignore = "Miri isolation does not support socket operations")]
    async fn bytes_codec_accepts_prepared_protobuf_and_decodes_empty_response() {
        let target = CalibrationTarget::spawn().await.unwrap();
        let channel = Endpoint::from_shared(format!("http://{}", target.address()))
            .unwrap()
            .connect()
            .await
            .unwrap();
        let mut client = tonic::client::Grpc::new(channel);
        client.ready().await.unwrap();

        let response = client
            .unary(
                tonic::Request::new(Bytes::from_static(b"\x08\x01")),
                PathAndQuery::from_static("/bench.Service/Call"),
                BytesCodec,
            )
            .await
            .unwrap();

        assert!(response.into_inner().is_empty());
    }
}
