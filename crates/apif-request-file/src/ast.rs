#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub message: String,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestKind {
    Http,
    Grpc,
    Graphql,
    WebSocket,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpVersion {
    Http11,
    Http2,
    Http2PriorKnowledge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseFile {
    pub path: String,
    pub overwrite: bool,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyKind {
    Raw,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Body {
    pub source: String,
    pub kind: BodyKind,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptKind {
    PreRequest,
    Response,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    pub kind: ScriptKind,
    pub source: String,
    pub source_is_file: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub name: String,
    pub value: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSocketMessage {
    pub source: String,
    pub wait_for_server: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub kind: RequestKind,
    pub name: Option<String>,
    pub comments: Vec<String>,
    pub method: Option<String>,
    pub target: String,
    pub http_version: Option<HttpVersion>,
    pub response_file: Option<ResponseFile>,
    pub headers: Vec<Header>,
    pub body: Option<Body>,
    pub websocket_messages: Vec<WebSocketMessage>,
    pub scripts: Vec<Script>,
    pub span: Span,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedFile {
    pub requests: Vec<Request>,
    pub file_variables: Vec<FileVariable>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileVariable {
    pub name: String,
    pub value: String,
    pub span: Span,
}
