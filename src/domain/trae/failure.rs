//! Only inspect protocol envelope fields. In particular a tool argument, prompt
//! or model output containing a "code" can never trigger credential recovery.
use serde_json::Value;

pub(crate) fn business_code(value: &Value) -> Option<String> {
    fn visit(v: &Value, depth: usize, best: &mut Option<(u8, String)>) {
        if depth > 6 {
            return;
        }
        match v {
            Value::Object(fields) => {
                for key in ["code", "Code"] {
                    let Some(code) = fields.get(key) else {
                        continue;
                    };
                    let code = match code {
                        Value::String(s) => s.trim().to_owned(),
                        Value::Number(n) => n.to_string(),
                        Value::Null => continue,
                        _ => "unknown".into(),
                    };
                    // Never echo arbitrary upstream strings. A specific refusal
                    // wins over an outer HTTP mirror or authentication envelope.
                    let (rank, public) = match code.as_str() {
                        "" | "0" => continue,
                        "4001" | "4023" | "1005" | "4008" | "4011" | "4015" | "4019" | "3003" => {
                            (4, code)
                        }
                        "1001" => (2, code),
                        _ if code.len() == 3 && matches!(code.parse::<u16>(), Ok(400..=599)) => {
                            (1, code)
                        }
                        _ => (3, "unknown".to_owned()),
                    };
                    if best.as_ref().is_none_or(|old| old.0 < rank) {
                        *best = Some((rank, public));
                    }
                }
                for key in ["data", "error", "details", "message", "Error", "Message"] {
                    if let Some(child) = fields.get(key) {
                        visit(child, depth + 1, best);
                    }
                }
            }
            Value::Array(values) => {
                for child in values {
                    visit(child, depth + 1, best);
                }
            }
            Value::String(text)
                if text.len() <= 16384 && text.trim_start().starts_with(['{', '[']) =>
            {
                if let Ok(child) = serde_json::from_str::<Value>(text) {
                    visit(&child, depth + 1, best);
                }
            }
            _ => {}
        }
    }
    let mut best = None;
    visit(value, 0, &mut best);
    best.map(|(_, code)| code)
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Failure {
    pub status: u16,
    pub transient: bool,
}

pub(crate) fn classify(http: u16, code: Option<&str>) -> Failure {
    let status = match code {
        Some("1001") => 401,
        Some("4001" | "4023") => 400,
        Some("1005" | "4008" | "4011") => 429,
        Some("4015" | "4019") => 403,
        None => return transport(http),
        Some(c) if c.parse::<u16>() == Ok(http) && (400..=599).contains(&http) => {
            return transport(http)
        }
        _ => 502,
    };
    Failure {
        status,
        transient: false,
    }
}

fn transport(http: u16) -> Failure {
    Failure {
        status: match http {
            400..=599 => http,
            _ => 502,
        },
        transient: matches!(http, 408 | 429 | 500..=599),
    }
}
