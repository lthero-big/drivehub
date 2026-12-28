//! Application-layer credential encryption (AES-256-GCM) for SQLite-stored secrets.
//!
//! Master key resolution order:
//! 1. `DRIVEHUB_MASTER_KEY` environment variable (32 bytes as 64-char hex or base64).
//! 2. `<data_dir>/.master.key` file (auto-generated on first start with `0600` permissions).
//! 3. Ephemeral in-memory key when `data_dir` is `None` (in-memory test instances).
//!
//! Ciphertexts carry the `enc:v1:` prefix (`enc:v1:<base64(nonce_12 || ciphertext || tag_16)>`).
//! Values without this prefix are transparently read as legacy plaintext so existing SQLite
//! databases upgrade without data loss and re-encrypt on next write.

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine as _;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use ring::rand::{SecureRandom, SystemRandom};
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

pub const ENC_PREFIX: &str = "enc:v1:";
pub const MASTER_KEY_ENV: &str = "DRIVEHUB_MASTER_KEY";
pub const MASTER_KEY_FILE: &str = ".master.key";

pub struct MasterKey {
    key: LessSafeKey,
    rng: SystemRandom,
}

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MasterKey").finish_non_exhaustive()
    }
}

impl MasterKey {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        let unbound = UnboundKey::new(&AES_256_GCM, &bytes).expect("AES-256-GCM accepts 32 bytes");
        Self {
            key: LessSafeKey::new(unbound),
            rng: SystemRandom::new(),
        }
    }

    pub fn generate() -> Result<Self> {
        let rng = SystemRandom::new();
        let mut bytes = [0u8; 32];
        rng.fill(&mut bytes)
            .map_err(|_| anyhow!("failed to generate random master key"))?;
        Ok(Self::from_bytes(bytes))
    }

    pub fn from_encoded(raw: &str) -> Result<Self> {
        Ok(Self::from_bytes(parse_key_material(raw)?))
    }

    /// Loads or initializes the master key from `DRIVEHUB_MASTER_KEY` or `<data_dir>/.master.key`.
    pub fn load(data_dir: Option<&Path>) -> Result<Self> {
        if let Ok(env_val) = std::env::var(MASTER_KEY_ENV) {
            let trimmed = env_val.trim();
            if !trimmed.is_empty() {
                return Self::from_encoded(trimmed)
                    .with_context(|| format!("invalid {MASTER_KEY_ENV}"));
            }
        }
        let Some(dir) = data_dir else {
            return Self::generate();
        };
        Self::load_or_create_file(&dir.join(MASTER_KEY_FILE))
    }

    /// Loads a key from `path`, creating it with `0600` permissions if absent.
    pub fn load_or_create_file(path: &Path) -> Result<Self> {
        if path.exists() {
            ensure_file_mode_0600(path);
            let raw = std::fs::read_to_string(path)
                .with_context(|| format!("reading master key file {}", path.display()))?;
            return Self::from_encoded(&raw)
                .with_context(|| format!("parsing master key file {}", path.display()));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating directory {}", parent.display()))?;
        }
        let rng = SystemRandom::new();
        let mut bytes = [0u8; 32];
        rng.fill(&mut bytes)
            .map_err(|_| anyhow!("failed to generate random master key"))?;
        let encoded = format!("{}\n", STANDARD.encode(bytes));

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(path) {
            Ok(mut f) => {
                f.write_all(encoded.as_bytes())
                    .with_context(|| format!("writing master key file {}", path.display()))?;
                f.sync_all()
                    .with_context(|| format!("syncing master key file {}", path.display()))?;
                ensure_file_mode_0600(path);
                Ok(Self::from_bytes(bytes))
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // Concurrent startup created the file first; read it.
                let raw = std::fs::read_to_string(path)
                    .with_context(|| format!("reading master key file {}", path.display()))?;
                Self::from_encoded(&raw)
                    .with_context(|| format!("parsing master key file {}", path.display()))
            }
            Err(e) => {
                Err(e).with_context(|| format!("creating master key file {}", path.display()))
            }
        }
    }

    /// Encrypts plaintext into `enc:v1:<base64(nonce || ciphertext || tag)>`.
    pub fn encrypt(&self, plaintext: &str) -> Result<String> {
        let mut nonce_bytes = [0u8; NONCE_LEN];
        self.rng
            .fill(&mut nonce_bytes)
            .map_err(|_| anyhow!("failed to generate AES-GCM nonce"))?;
        let mut in_out = plaintext.as_bytes().to_vec();
        self.key
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce_bytes),
                Aad::empty(),
                &mut in_out,
            )
            .map_err(|_| anyhow!("AES-256-GCM encryption failed"))?;
        let mut payload = Vec::with_capacity(NONCE_LEN + in_out.len());
        payload.extend_from_slice(&nonce_bytes);
        payload.extend_from_slice(&in_out);
        Ok(format!("{ENC_PREFIX}{}", STANDARD.encode(payload)))
    }

    /// Decrypts `enc:v1:...` ciphertexts, or returns non-prefixed legacy plaintext as-is.
    pub fn decrypt(&self, stored: &str) -> Result<String> {
        let Some(encoded) = stored.strip_prefix(ENC_PREFIX) else {
            return Ok(stored.to_string());
        };
        let mut payload = STANDARD
            .decode(encoded.trim())
            .or_else(|_| STANDARD_NO_PAD.decode(encoded.trim()))
            .context("invalid base64 in encrypted credential")?;
        let min_len = NONCE_LEN + AES_256_GCM.tag_len();
        if payload.len() < min_len {
            bail!("encrypted credential payload too short");
        }
        let mut nonce_bytes = [0u8; NONCE_LEN];
        nonce_bytes.copy_from_slice(&payload[..NONCE_LEN]);
        let plain = self
            .key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce_bytes),
                Aad::empty(),
                &mut payload[NONCE_LEN..],
            )
            .map_err(|_| {
                anyhow!("credential decryption failed (key mismatch or corrupted data)")
            })?;
        String::from_utf8(plain.to_vec()).context("decrypted credential is not valid UTF-8")
    }

    /// Encrypts all non-empty sensitive option values in a mount options map.
    pub fn encrypt_options(
        &self,
        opts: &HashMap<String, String>,
    ) -> Result<HashMap<String, String>> {
        let mut out = HashMap::with_capacity(opts.len());
        for (k, v) in opts {
            if is_secret_option_key(k) && !v.is_empty() && !is_encrypted(v) {
                out.insert(k.clone(), self.encrypt(v)?);
            } else {
                out.insert(k.clone(), v.clone());
            }
        }
        Ok(out)
    }

    /// Decrypts all encrypted option values in a mount options map (legacy plaintext passes through).
    pub fn decrypt_options(
        &self,
        opts: &HashMap<String, String>,
    ) -> Result<HashMap<String, String>> {
        let mut out = HashMap::with_capacity(opts.len());
        for (k, v) in opts {
            if is_encrypted(v) {
                out.insert(k.clone(), self.decrypt(v)?);
            } else {
                out.insert(k.clone(), v.clone());
            }
        }
        Ok(out)
    }
}

pub fn is_encrypted(value: &str) -> bool {
    value.starts_with(ENC_PREFIX)
}

/// Returns true for mount option keys holding credentials that must be encrypted at rest
/// and masked (`***`) in API responses.
pub fn is_secret_option_key(k: &str) -> bool {
    let l = k.to_ascii_lowercase();
    [
        "secret",
        "password",
        "token",
        "cookie",
        "api_key",
        "apikey",
        "private_key",
    ]
    .iter()
    .any(|s| l.contains(s))
        || matches!(l.as_str(), "uid" | "cid" | "seid" | "kid")
}

/// Strips any known secret values and URL basic-auth credentials from diagnostic error text.
pub fn redact_secrets(msg: &str, secrets: &[&str]) -> String {
    let mut s = msg.to_string();
    // Sort longer secrets first so partial overlaps don't leave fragments.
    let mut ordered: Vec<&str> = secrets
        .iter()
        .copied()
        .map(str::trim)
        .filter(|v| v.len() >= 3)
        .collect();
    ordered.sort_by_key(|v| std::cmp::Reverse(v.len()));
    for sec in ordered {
        if s.contains(sec) {
            s = s.replace(sec, "[REDACTED]");
        }
    }
    // Redact inline URL credentials like `https://user:pass@host`.
    s = redact_url_userinfo(&s);
    // Keep error summaries bounded and single-line friendly.
    let trimmed = s.trim();
    if trimmed.chars().count() > 500 {
        let mut out: String = trimmed.chars().take(497).collect();
        out.push_str("...");
        out
    } else {
        trimmed.to_string()
    }
}

fn redact_url_userinfo(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(scheme_pos) = rest.find("://") {
        let after_scheme = scheme_pos + 3;
        out.push_str(&rest[..after_scheme]);
        rest = &rest[after_scheme..];
        let authority_end = rest
            .find(['/', '?', '#', ' ', '\t', '\n', '\r', '"', '\''])
            .unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        if let Some(at_pos) = authority.rfind('@') {
            out.push_str("[REDACTED]@");
            out.push_str(&authority[at_pos + 1..]);
        } else {
            out.push_str(authority);
        }
        rest = &rest[authority_end..];
    }
    out.push_str(rest);
    out
}

fn parse_key_material(raw: &str) -> Result<[u8; 32]> {
    let s = raw.trim();
    if s.is_empty() {
        bail!("master key is empty");
    }
    if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        let bytes = hex::decode(s).context("invalid hex master key")?;
        return bytes
            .try_into()
            .map_err(|_| anyhow!("hex master key must be 32 bytes"));
    }
    let decoded = STANDARD
        .decode(s)
        .or_else(|_| STANDARD_NO_PAD.decode(s))
        .or_else(|_| URL_SAFE.decode(s))
        .or_else(|_| URL_SAFE_NO_PAD.decode(s))
        .context("master key must be 64-char hex or base64-encoded 32 bytes")?;
    decoded
        .try_into()
        .map_err(|v: Vec<u8>| anyhow!("master key must decode to 32 bytes, got {}", v.len()))
}

fn ensure_file_mode_0600(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes_gcm_roundtrip_and_nonce_uniqueness() {
        let k = MasterKey::from_bytes([0x42; 32]);
        let c1 = k.encrypt("super-secret-token").unwrap();
        let c2 = k.encrypt("super-secret-token").unwrap();
        assert!(c1.starts_with(ENC_PREFIX));
        assert!(c2.starts_with(ENC_PREFIX));
        assert_ne!(c1, c2, "random nonce must produce distinct ciphertexts");
        assert!(!c1.contains("super-secret-token"));
        assert_eq!(k.decrypt(&c1).unwrap(), "super-secret-token");
        assert_eq!(k.decrypt(&c2).unwrap(), "super-secret-token");
    }

    #[test]
    fn wrong_key_and_tampered_ciphertext_fail() {
        let k1 = MasterKey::from_bytes([0x11; 32]);
        let k2 = MasterKey::from_bytes([0x22; 32]);
        let ct = k1.encrypt("my-api-key").unwrap();
        assert!(k2.decrypt(&ct).is_err());

        // Tamper one character in the base64 payload.
        let mut tampered = ct.clone();
        let last = tampered.pop().unwrap();
        tampered.push(if last == 'A' { 'B' } else { 'A' });
        assert!(k1.decrypt(&tampered).is_err());
    }

    #[test]
    fn legacy_plaintext_reads_transparently() {
        let k = MasterKey::from_bytes([0x33; 32]);
        assert!(!is_encrypted("plain-password-123"));
        assert_eq!(
            k.decrypt("plain-password-123").unwrap(),
            "plain-password-123"
        );
    }

    #[test]
    fn parses_hex_and_base64_master_keys() {
        let raw = [0xab; 32];
        let hex_key = hex::encode(raw);
        let b64_key = STANDARD.encode(raw);
        let k_hex = MasterKey::from_encoded(&hex_key).unwrap();
        let k_b64 = MasterKey::from_encoded(&b64_key).unwrap();
        let ct = k_hex.encrypt("hello").unwrap();
        assert_eq!(k_b64.decrypt(&ct).unwrap(), "hello");

        assert!(MasterKey::from_encoded("too-short").is_err());
        assert!(MasterKey::from_encoded(&hex::encode([0u8; 16])).is_err());
    }

    #[test]
    fn persists_master_key_file_with_0600_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(MASTER_KEY_FILE);
        let k1 = MasterKey::load_or_create_file(&path).unwrap();
        assert!(path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let ct = k1.encrypt("persisted-secret").unwrap();
        let k2 = MasterKey::load_or_create_file(&path).unwrap();
        assert_eq!(k2.decrypt(&ct).unwrap(), "persisted-secret");
    }

    #[test]
    fn options_encryption_only_encrypts_sensitive_keys() {
        let k = MasterKey::from_bytes([0x55; 32]);
        let opts = HashMap::from([
            ("endpoint".into(), "https://s3.example.com".into()),
            ("bucket".into(), "photos".into()),
            ("secret_access_key".into(), "AWS_SECRET_XYZ".into()),
            ("password".into(), "hunter2".into()),
            ("refresh_token".into(), "rt_12345".into()),
            ("client_secret".into(), "cs_99999".into()),
            ("cookie".into(), "UID=1; CID=2".into()),
            ("captcha_token".into(), "cap_abc".into()),
        ]);
        let enc = k.encrypt_options(&opts).unwrap();
        assert_eq!(enc["endpoint"], "https://s3.example.com");
        assert_eq!(enc["bucket"], "photos");
        for key in [
            "secret_access_key",
            "password",
            "refresh_token",
            "client_secret",
            "cookie",
            "captcha_token",
        ] {
            assert!(is_encrypted(&enc[key]), "expected {key} to be encrypted");
            assert_ne!(enc[key], opts[key]);
        }
        let dec = k.decrypt_options(&enc).unwrap();
        assert_eq!(dec, opts);
    }

    #[test]
    fn redact_secrets_strips_credentials_and_url_userinfo() {
        let msg =
            "request to https://alice:s3cr3tPass@dav.example.com/root failed: bad token tok_xyz987";
        let out = redact_secrets(msg, &["tok_xyz987", "s3cr3tPass"]);
        assert!(!out.contains("s3cr3tPass"));
        assert!(!out.contains("tok_xyz987"));
        assert!(out.contains("dav.example.com/root"));
        assert!(out.contains("[REDACTED]"));
    }
}
