//! Credentials for a single Ollama installation bound by its owner in the browser.
use anyhow::{bail, Context};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use ed25519_dalek::{Signer, SigningKey};
use rand::rngs::OsRng;
use url::Url;
use zeroize::Zeroizing;

pub const DEVICE_SLOT: &str = "/settingsConfig/ollamaDeviceKey";
pub const DRIVER_ID: &str = "ollama.device_chat";
pub fn device_profile(id: &str) -> bool {
    matches!(id, "claude.ollama_device" | "codex.ollama_device")
}

// A missing account ID represents a pending browser binding. The whole record is
// one encrypted provider slot, so identity and signing material rotate together.
pub struct DeviceKey {
    key: SigningKey,
    account: Option<uuid::Uuid>,
}

impl DeviceKey {
    pub fn generate() -> Self {
        Self {
            key: SigningKey::generate(&mut OsRng),
            account: None,
        }
    }
    pub fn account(&self) -> Option<uuid::Uuid> {
        self.account
    }
    pub fn clear_binding(&mut self) {
        self.account = None;
    }

    pub fn bind(&mut self, id: &str) -> anyhow::Result<()> {
        let id = uuid::Uuid::parse_str(id).context("invalid Ollama account ID")?;
        if id.is_nil() || self.account.is_some_and(|old| old != id) {
            bail!("Ollama device account changed");
        }
        self.account = Some(id);
        Ok(())
    }
    pub fn encode(&self) -> Zeroizing<String> {
        let seed = Zeroizing::new(STANDARD.encode(self.key.as_bytes()));
        Zeroizing::new(format!(
            "{}:{}",
            self.account.map(|id| id.to_string()).unwrap_or_default(),
            seed.as_str()
        ))
    }
    pub fn decode(record: &str) -> anyhow::Result<Self> {
        let (account, seed) = record
            .split_once(':')
            .context("invalid Ollama device credential")?;
        let seed = Zeroizing::new(
            STANDARD
                .decode(seed)
                .context("invalid Ollama device credential")?,
        );
        let bytes: &[u8; 32] = seed
            .as_slice()
            .try_into()
            .context("invalid Ollama device credential")?;
        let mut device = Self {
            key: SigningKey::from_bytes(bytes),
            account: None,
        };
        if !account.is_empty() {
            device.bind(account)?;
        }
        Ok(device)
    }
    fn public_blob(&self) -> String {
        let algorithm = b"ssh-ed25519";
        let mut wire = Vec::with_capacity(51);
        wire.extend_from_slice(&(algorithm.len() as u32).to_be_bytes());
        wire.extend_from_slice(algorithm);
        wire.extend_from_slice(&32u32.to_be_bytes());
        wire.extend_from_slice(self.key.verifying_key().as_bytes());
        STANDARD.encode(wire)
    }
    pub fn encoded_public_key(&self) -> String {
        URL_SAFE_NO_PAD.encode(format!("ssh-ed25519 {}", self.public_blob()))
    }
    pub fn connect_url(&self) -> String {
        let mut url = Url::parse("https://ollama.com/connect").expect("official URL");
        url.query_pairs_mut()
            .append_pair("name", env!("CARGO_PKG_NAME"))
            .append_pair("key", &self.encoded_public_key());
        url.into()
    }
    pub fn authorize(&self, method: &str, url: &mut Url, ts: i64) -> anyhow::Result<String> {
        let official = url.origin() == Url::parse("https://ollama.com")?.origin();
        #[cfg(test)]
        let official = official || (url.scheme() == "http" && url.host_str() == Some("127.0.0.1"));
        let path = url.path();
        let allowed = match method {
            "GET" => matches!(
                path,
                "/api/balance" | "/api/usage" | "/v1/models" | "/api/tags"
            ),
            "POST" => matches!(path, "/api/me" | "/v1/chat/completions"),
            "DELETE" => path == format!("/api/user/keys/{}", self.encoded_public_key()),
            _ => false,
        };
        if !official
            || !allowed
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            bail!("invalid Ollama device endpoint");
        }
        if self.account.is_none() && !(path == "/api/me" || method == "DELETE") {
            bail!("Ollama device is awaiting browser sign-in");
        }
        // net/url.Values.Encode sorts by key, preserving repeated values' order.
        let mut pairs: Vec<_> = url
            .query_pairs()
            .filter(|(k, _)| k != "ts")
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        pairs.push(("ts".into(), ts.to_string()));
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        url.query_pairs_mut().clear().extend_pairs(pairs);
        let target = &url[url::Position::BeforePath..url::Position::AfterQuery];
        let signature = self.key.sign(format!("{method},{target}").as_bytes());
        Ok(format!(
            "{}:{}",
            self.public_blob(),
            STANDARD.encode(signature.to_bytes())
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};

    #[test]
    fn device_connect_and_signature_use_the_same_openssh_key_and_final_uri() {
        let mut device = DeviceKey::generate();
        let link = Url::parse(&device.connect_url()).unwrap();
        let encoded = link.query_pairs().find(|(k, _)| k == "key").unwrap().1;
        let public_text =
            String::from_utf8(URL_SAFE_NO_PAD.decode(encoded.as_bytes()).unwrap()).unwrap();
        let public = public_text.strip_prefix("ssh-ed25519 ").unwrap();
        let wire = STANDARD.decode(public).unwrap();
        assert_eq!(&wire[..19], b"\x00\x00\x00\x0bssh-ed25519\x00\x00\x00\x20");
        let verifier = VerifyingKey::from_bytes(wire[19..].try_into().unwrap()).unwrap();
        let mut url =
            Url::parse("https://ollama.com/api/usage?range=7d&ts=0&group_by=model").unwrap();
        assert!(device.authorize("GET", &mut url, 10).is_err());
        device.bind("00000000-0000-4000-8000-000000000001").unwrap();
        let restored = DeviceKey::decode(&device.encode()).unwrap();
        let (pk, signature) = restored
            .authorize("GET", &mut url, 10)
            .unwrap()
            .split_once(':')
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
            .unwrap();
        assert_eq!(pk, public);
        assert_eq!(url.query(), Some("group_by=model&range=7d&ts=10"));
        verifier
            .verify(
                b"GET,/api/usage?group_by=model&range=7d&ts=10",
                &Signature::from_slice(&STANDARD.decode(signature).unwrap()).unwrap(),
            )
            .unwrap();
        for endpoint in [
            "https://example.org/v1/chat/completions",
            "https://ollama.com:444/v1/chat/completions",
            "https://ollama.com/api/push",
        ] {
            assert!(restored
                .authorize("POST", &mut Url::parse(endpoint).unwrap(), 10)
                .is_err());
        }
    }
}
