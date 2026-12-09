pub(super) mod request;
pub(super) mod response;
pub(super) mod transport;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RequestRejection {
    ContentPolicy,
    ToolConfiguration,
}

impl RequestRejection {
    const CONTENT_POLICY_MARKER: &'static str = "[CC_DEVIN_CONTENT_POLICY_BLOCKED]";
    const TOOL_CONFIGURATION_MARKER: &'static str = "[CC_DEVIN_TOOL_CONFIGURATION_REJECTED]";

    fn from_upstream(code: &str, message: &str) -> Option<Self> {
        if code != "permission_denied" {
            return None;
        }
        let message = message.trim().to_ascii_lowercase();
        if message.starts_with("your request was blocked by our content policy") {
            Some(Self::ContentPolicy)
        } else if message.starts_with("unable to process request due to an mcp configuration issue")
        {
            Some(Self::ToolConfiguration)
        } else {
            None
        }
    }

    pub(super) fn marker(self) -> &'static str {
        match self {
            Self::ContentPolicy => Self::CONTENT_POLICY_MARKER,
            Self::ToolConfiguration => Self::TOOL_CONFIGURATION_MARKER,
        }
    }

    pub(super) fn from_marker(message: &str) -> Option<Self> {
        match message {
            Self::CONTENT_POLICY_MARKER => Some(Self::ContentPolicy),
            Self::TOOL_CONFIGURATION_MARKER => Some(Self::ToolConfiguration),
            _ => None,
        }
    }

    pub(super) fn code(self) -> &'static str {
        match self {
            Self::ContentPolicy => "tokenswitch_devin_content_policy_blocked",
            Self::ToolConfiguration => "tokenswitch_devin_tool_configuration_rejected",
        }
    }

    pub(super) fn client_message(self) -> &'static str {
        match self {
            Self::ContentPolicy => "Devin blocked this request under its content policy",
            Self::ToolConfiguration => "Devin rejected this request's tool configuration",
        }
    }
}

pub(super) fn random_id() -> String {
    uuid::Uuid::new_v4().to_string()
}
