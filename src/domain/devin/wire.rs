use prost::Message;

#[derive(Message)]
#[prost(skip_debug)]
pub(crate) struct ClientMetadata {
    #[prost(string, tag = "1")]
    pub client_name: String,
    #[prost(string, tag = "2")]
    pub client_version: String,
    #[prost(string, tag = "3")]
    pub session_token: String,
    #[prost(string, tag = "4")]
    pub language: String,
    #[prost(string, tag = "5")]
    pub os: String,
    #[prost(string, tag = "7")]
    pub cli_version: String,
    #[prost(string, tag = "12")]
    pub client_type: String,
    #[prost(string, tag = "31")]
    pub fingerprint: String,
}

impl ClientMetadata {
    pub(crate) fn new(session: &super::DevinSession, fingerprint: &str) -> Self {
        const CLIENT: &str = "chisel";
        const VERSION: &str = "3000.10.21";
        Self {
            client_name: CLIENT.into(),
            client_version: VERSION.into(),
            session_token: session.as_str().into(),
            language: "en".into(),
            os: match std::env::consts::OS {
                "macos" => "darwin",
                other => other,
            }
            .into(),
            cli_version: VERSION.into(),
            client_type: CLIENT.into(),
            fingerprint: fingerprint.into(),
        }
    }
}

#[derive(Message)]
#[prost(skip_debug)]
pub(crate) struct MetadataRequest {
    #[prost(message, required, tag = "1")]
    pub metadata: ClientMetadata,
}

#[derive(Message)]
#[prost(skip_debug)]
pub(crate) struct ChatRequest {
    #[prost(message, required, tag = "1")]
    pub metadata: ClientMetadata,
    #[prost(string, tag = "2")]
    pub system: String,
    #[prost(message, repeated, tag = "3")]
    pub prompts: Vec<Prompt>,
    #[prost(uint32, tag = "7")]
    pub mode: u32,
    #[prost(message, required, tag = "8")]
    pub completion: CompletionConfig,
    #[prost(message, repeated, tag = "10")]
    pub tools: Vec<Tool>,
    #[prost(message, required, tag = "15")]
    pub session: Session,
    #[prost(string, tag = "16")]
    pub cascade_id: String,
    #[prost(uint32, tag = "20")]
    pub chat_type: u32,
    #[prost(string, tag = "21")]
    pub model_uid: String,
}

#[derive(Message)]
pub(crate) struct Prompt {
    #[prost(string, tag = "1")]
    pub id: String,
    #[prost(uint32, tag = "2")]
    pub source: u32,
    #[prost(string, optional, tag = "3")]
    pub text: Option<String>,
    #[prost(message, repeated, tag = "6")]
    pub calls: Vec<ToolCall>,
    #[prost(string, tag = "7")]
    pub result_id: String,
    #[prost(message, repeated, tag = "10")]
    pub images: Vec<Image>,
    #[prost(string, tag = "11")]
    pub thinking: String,
    #[prost(bytes = "vec", tag = "12")]
    pub signature: Vec<u8>,
    #[prost(string, tag = "18")]
    pub signature_type: String,
}

#[derive(Message)]
pub(crate) struct Image {
    #[prost(string, tag = "1")]
    pub base64_data: String,
    #[prost(string, tag = "2")]
    pub mime_type: String,
}

#[derive(Message)]
pub(crate) struct Tool {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(string, tag = "2")]
    pub description: String,
    #[prost(bytes = "vec", tag = "3")]
    pub parameters: Vec<u8>,
}

#[derive(Message)]
pub(crate) struct ToolCall {
    #[prost(string, tag = "1")]
    pub id: String,
    #[prost(string, tag = "2")]
    pub name: String,
    #[prost(string, tag = "3")]
    pub arguments: String,
}

#[derive(Message)]
pub(crate) struct Session {
    #[prost(string, tag = "1")]
    pub id: String,
    #[prost(uint32, tag = "2")]
    pub turn: u32,
    #[prost(uint32, tag = "3")]
    pub mode: u32,
    #[prost(uint32, tag = "4")]
    pub boundary: u32,
}

#[derive(Message)]
pub(crate) struct CompletionConfig {
    #[prost(uint32, tag = "1")]
    pub stream: u32,
    #[prost(uint64, tag = "2")]
    pub max_tokens: u64,
    #[prost(uint32, tag = "3")]
    pub fixed_limit: u32,
    #[prost(double, optional, tag = "5")]
    pub temperature: Option<f64>,
    #[prost(uint32, tag = "7")]
    pub top_k: u32,
    #[prost(double, tag = "8")]
    pub top_p: f64,
}

#[derive(Message)]
pub(crate) struct ChatFrame {
    #[prost(bytes = "bytes", repeated, tag = "3")]
    pub text: Vec<bytes::Bytes>,
    #[prost(uint64, tag = "5")]
    pub stop: u64,
    #[prost(message, repeated, tag = "6")]
    pub calls: Vec<ToolDelta>,
    #[prost(message, repeated, tag = "7")]
    pub usage: Vec<WireUsage>,
    #[prost(bytes = "bytes", repeated, tag = "9")]
    pub thinking: Vec<bytes::Bytes>,
    #[prost(bytes = "bytes", repeated, tag = "10")]
    pub signature: Vec<bytes::Bytes>,
    #[prost(string, tag = "21")]
    pub signature_type: String,
    #[prost(message, repeated, tag = "28")]
    pub dimensions: Vec<MetricGroup>,
}

#[derive(Message)]
pub(crate) struct ToolDelta {
    #[prost(string, tag = "1")]
    pub id: String,
    #[prost(string, tag = "2")]
    pub name: String,
    #[prost(bytes = "bytes", tag = "3")]
    pub arguments: bytes::Bytes,
    #[prost(bytes = "bytes", tag = "4")]
    pub invalid_json: bytes::Bytes,
    #[prost(bool, tag = "6")]
    pub custom: bool,
}

#[derive(Message)]
pub(crate) struct WireUsage {
    #[prost(uint64, repeated, packed = "false", tag = "2")]
    pub prompt: Vec<u64>,
    #[prost(uint64, optional, tag = "3")]
    pub completion: Option<u64>,
    #[prost(uint64, repeated, packed = "false", tag = "4")]
    pub cache_write: Vec<u64>,
    #[prost(uint64, optional, tag = "5")]
    pub cache_read: Option<u64>,
    #[prost(uint64, optional, tag = "6")]
    pub status: Option<u64>,
    #[prost(bytes = "bytes", repeated, tag = "8")]
    pub headers: Vec<bytes::Bytes>,
    #[prost(string, tag = "9")]
    pub model: String,
}

#[derive(Message)]
pub(crate) struct MetricGroup {
    #[prost(string, tag = "1")]
    pub title: String,
    #[prost(message, repeated, tag = "2")]
    pub metrics: Vec<Metric>,
}

#[derive(Message)]
pub(crate) struct Metric {
    #[prost(message, optional, tag = "4")]
    pub value: Option<MetricValue>,
    #[prost(string, tag = "5")]
    pub name: String,
}

#[derive(Message)]
pub(crate) struct MetricValue {
    #[prost(float, optional, tag = "2")]
    pub value: Option<f32>,
}
