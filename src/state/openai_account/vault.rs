//! The optional Admin key never enters ProviderStore, backup payloads or
//! inference auth. Ciphertext is bound to this provider and inference secret.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use chacha20poly1305::{
    aead::{Aead, Payload},
    KeyInit, XChaCha20Poly1305, XNonce,
};
use rand::rngs::OsRng;
use rsa::{pkcs8::EncodePublicKey, Oaep, RsaPrivateKey};
use zeroize::{Zeroize, ZeroizeOnDrop};

const ERROR: &str = "credential_storage";
const ENVELOPE: &str = "invalid_envelope";
const CONTEXT: &[u8] = b"tokenswitch-client/openai-admin/v1";
const NONCE: usize = 24;

#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    pub token: String,
    pub org: String,
    pub project: String,
    pub key_id: String,
}

pub(super) fn file(dir: &Path, id: &str) -> PathBuf {
    dir.join("openai-admin").join(format!(
        "{}.enc",
        hex::encode(Sha256::digest(id.as_bytes()))
    ))
}

pub(super) fn remove(dir: &Path, id: &str) -> Result<()> {
    let path = file(dir, id);
    match std::fs::remove_file(&path) {
        Ok(()) => {
            crate::infra::storage::sync_directory(&dir.join("openai-admin")).map_err(|_| ERROR)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(ERROR),
    }
}

fn cipher(dir: &Path) -> Result<XChaCha20Poly1305> {
    let root = crate::infra::credentials::load_root_key(dir).map_err(|_| ERROR)?;
    let mut derived = Zeroizing::new([0u8; 32]);
    hkdf::Hkdf::<Sha256>::new(None, &root.key)
        .expand(CONTEXT, &mut *derived)
        .map_err(|_| ERROR)?;
    Ok(XChaCha20Poly1305::new((&*derived).into()))
}

fn aad(id: &str, epoch: u64, secret: &str) -> [u8; 32] {
    Sha256::new()
        .chain_update(CONTEXT)
        .chain_update(epoch.to_be_bytes())
        .chain_update(Sha256::digest(id.as_bytes()))
        .chain_update(Sha256::digest(secret.as_bytes()))
        .finalize()
        .into()
}

pub(super) fn save(
    dir: &Path,
    id: &str,
    epoch: u64,
    secret: &str,
    binding: &Binding,
) -> Result<()> {
    let mut nonce = [0u8; NONCE];
    OsRng.fill_bytes(&mut nonce);
    let data = Zeroizing::new(serde_json::to_vec(binding).map_err(|_| ERROR)?);
    let mut bytes = nonce.to_vec();
    bytes.extend(
        cipher(dir)?
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &data,
                    aad: &aad(id, epoch, secret),
                },
            )
            .map_err(|_| ERROR)?,
    );
    crate::infra::storage::write_bytes_atomic(&file(dir, id), &bytes).map_err(|_| ERROR)
}

pub(super) fn read(dir: &Path, id: &str, epoch: u64, secret: &str) -> Result<Binding> {
    let path = file(dir, id);
    let meta = std::fs::symlink_metadata(&path).map_err(|_| ERROR)?;
    if !meta.is_file() || meta.len() > 4096 {
        return Err(ERROR);
    }
    let data = std::fs::read(path).map_err(|_| ERROR)?;
    if data.len() <= NONCE {
        return Err(ERROR);
    }
    let (nonce, msg) = data.split_at(NONCE);
    let bytes = Zeroizing::new(
        cipher(dir)?
            .decrypt(
                XNonce::from_slice(nonce),
                Payload {
                    msg,
                    aad: &aad(id, epoch, secret),
                },
            )
            .map_err(|_| ERROR)?,
    );
    serde_json::from_slice(&bytes).map_err(|_| ERROR)
}

// A short-lived OAEP label ties browser ciphertext to a specific setup flow.
// Router tunnel requests carry no plaintext Admin key.
#[derive(Default)]
pub(super) struct Transport(tokio::sync::OnceCell<Arc<RsaPrivateKey>>);
impl Transport {
    pub(super) async fn public_key(&self) -> Result<String> {
        let private = self
            .0
            .get_or_try_init(|| async {
                tokio::task::spawn_blocking(|| {
                    RsaPrivateKey::new(&mut OsRng, 3072)
                        .map(Arc::new)
                        .map_err(|_| ENVELOPE)
                })
                .await
                .map_err(|_| ENVELOPE)?
            })
            .await?;
        Ok(STANDARD.encode(
            private
                .to_public_key()
                .to_public_key_der()
                .map_err(|_| ENVELOPE)?
                .as_bytes(),
        ))
    }

    pub(super) async fn open(
        &self,
        ciphertext: &str,
        challenge: String,
    ) -> Result<Zeroizing<String>> {
        if ciphertext.len() > 600 {
            return Err(ENVELOPE);
        }
        let key = self.0.get().ok_or(ENVELOPE)?.clone();
        let data = STANDARD.decode(ciphertext).map_err(|_| ENVELOPE)?;
        tokio::task::spawn_blocking(move || {
            let bytes = Zeroizing::new(
                key.decrypt_blinded(
                    &mut OsRng,
                    Oaep::new_with_label::<Sha256, _>(challenge),
                    &data,
                )
                .map_err(|_| ENVELOPE)?,
            );
            Ok(Zeroizing::new(
                std::str::from_utf8(&bytes)
                    .map_err(|_| ENVELOPE)?
                    .trim()
                    .to_owned(),
            ))
        })
        .await
        .map_err(|_| ENVELOPE)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn secrets_stay_local_and_are_bound_to_both_provider_and_credential() {
        let dir = &std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        crate::infra::credentials::load_or_create_root_key(dir).unwrap();
        let b = Binding {
            token: "example-admin-secret".into(),
            org: "org".into(),
            project: "project".into(),
            key_id: "key".into(),
        };
        save(dir, "p", 1, "inference", &b).unwrap();
        assert!(
            !String::from_utf8_lossy(&std::fs::read(file(dir, "p")).unwrap()).contains(&b.token)
        );
        assert_eq!(read(dir, "p", 1, "inference").unwrap().token, b.token);
        assert!(read(dir, "p", 2, "inference").is_err());
        assert!(read(dir, "p", 1, "other").is_err());
        std::fs::copy(file(dir, "p"), file(dir, "other")).unwrap();
        assert!(read(dir, "other", 1, "inference").is_err());
        remove(dir, "p").unwrap();
        assert!(!file(dir, "p").exists());
        assert!(!super::super::super::backup_targets(dir)
            .iter()
            .any(|path| file(dir, "p").starts_with(path)));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
