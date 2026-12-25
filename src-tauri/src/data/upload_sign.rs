//! 上传请求设备加签：机器码标明设备身份，deviceSecret 只留在本地参与 HMAC-SHA256。
//! 规范串覆盖方法、路径与查询、时间戳、nonce、幂等键与 body 哈希，防篡改与重放；
//! 服务端按 deviceId 找到登记的密钥验签，并校验时间窗与 nonce 唯一性。

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const HEADER_DEVICE_ID: &str = "X-Device-Id";
pub const HEADER_TIMESTAMP: &str = "X-Timestamp";
pub const HEADER_NONCE: &str = "X-Nonce";
pub const HEADER_SIGNATURE: &str = "X-Signature";

static NONCE_SEQ: AtomicU64 = AtomicU64::new(0);

/// 单请求唯一 nonce：纳秒 + 进程内序号 + pid，避免引入 rand 依赖。
pub fn next_nonce() -> String {
    let seq = NONCE_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.subsec_nanos())
        .unwrap_or(0);
    format!("{nanos:08x}{seq:08x}{:04x}", std::process::id())
}

/// 取 URL 的 path + query（不含 fragment），客户端与服务端必须按同一口径拼规范串。
pub fn url_path_and_query(url: &str) -> String {
    let after_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let without_fragment = after_scheme.split('#').next().unwrap_or("");
    match without_fragment.find('/') {
        Some(index) => without_fragment[index..].to_string(),
        None => "/".to_string(),
    }
}

/// 规范串：每个字段独占一行，body 用 SHA-256 摘要，避免大 body 直接进入签名输入。
pub fn canonical_string(
    method: &str,
    path_and_query: &str,
    timestamp_ms: i64,
    nonce: &str,
    idempotency_key: &str,
    body: &[u8],
) -> String {
    let body_hash = hex::encode(Sha256::digest(body));
    format!("{method}\n{path_and_query}\n{timestamp_ms}\n{nonce}\n{idempotency_key}\n{body_hash}")
}

pub struct SignatureHeaders {
    pub device_id: String,
    pub timestamp: String,
    pub nonce: String,
    pub signature: String,
}

/// 生成四个签名头；密钥或机器码缺失时返回错误，绝不降级为弱签名。
pub fn sign_request(
    secret: &str,
    device_id: &str,
    method: &str,
    path_and_query: &str,
    timestamp_ms: i64,
    nonce: &str,
    idempotency_key: &str,
    body: &[u8],
) -> Result<SignatureHeaders, String> {
    if secret.is_empty() {
        return Err("uploadDeviceSecret 未配置".into());
    }
    if device_id.is_empty() {
        return Err("机器码不可用".into());
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
        .map_err(|error| format!("设备签名密钥初始化失败：{error}"))?;
    mac.update(
        canonical_string(
            method,
            path_and_query,
            timestamp_ms,
            nonce,
            idempotency_key,
            body,
        )
        .as_bytes(),
    );
    Ok(SignatureHeaders {
        device_id: device_id.to_string(),
        timestamp: timestamp_ms.to_string(),
        nonce: nonce.to_string(),
        signature: hex::encode(mac.finalize().into_bytes()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_path_and_query() {
        assert_eq!(
            url_path_and_query("http://192.168.1.10:8080/upload?mode=1#frag"),
            "/upload?mode=1"
        );
        assert_eq!(url_path_and_query("https://api.example.com"), "/");
    }

    #[test]
    fn nonce_is_hex_and_unique() {
        let a = next_nonce();
        let b = next_nonce();
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn signature_binds_body_path_nonce_and_key() {
        let body = br#"{"text":"ABC123"}"#;
        let base = sign_request(
            "secret-A",
            "0123-4567-89AB-CDEF",
            "POST",
            "/upload",
            1700000000000,
            "nonce1",
            "QUJDMTIz",
            body,
        )
        .unwrap();
        assert_eq!(base.signature.len(), 64);
        assert!(base.signature.chars().all(|c| c.is_ascii_hexdigit()));

        let mutate = |secret, path, nonce, idempotency, body: &[u8]| {
            sign_request(
                secret,
                "0123-4567-89AB-CDEF",
                "POST",
                path,
                1700000000000,
                nonce,
                idempotency,
                body,
            )
            .unwrap()
            .signature
        };
        assert_ne!(
            base.signature,
            mutate("secret-B", "/upload", "nonce1", "QUJDMTIz", body)
        );
        assert_ne!(
            base.signature,
            mutate("secret-A", "/other", "nonce1", "QUJDMTIz", body)
        );
        assert_ne!(
            base.signature,
            mutate("secret-A", "/upload", "nonce2", "QUJDMTIz", body)
        );
        assert_ne!(
            base.signature,
            mutate("secret-A", "/upload", "nonce1", "T1RoZXI=", body)
        );
        assert_ne!(
            base.signature,
            mutate(
                "secret-A",
                "/upload",
                "nonce1",
                "QUJDMTIz",
                br#"{"text":"XXX"}"#
            )
        );
    }

    #[test]
    fn matches_python_hmac_test_vector() {
        let headers = sign_request(
            "device-secret-from-admin",
            "0123-4567-89AB-CDEF",
            "POST",
            "/upload",
            1700000000000,
            "nonce1",
            "QUJDMTIz",
            br#"{"text":"ABC123"}"#,
        )
        .unwrap();
        assert_eq!(
            headers.signature,
            "34eb826fdefa2601ba5039e79ede3bc6e3b93d97814d959a9784e7255638423c"
        );
    }

    #[test]
    fn missing_secret_or_device_id_is_rejected() {
        assert!(sign_request("", "0123-4567-89AB-CDEF", "POST", "/", 1, "n", "k", b"{}").is_err());
        assert!(sign_request("secret", "", "POST", "/", 1, "n", "k", b"{}").is_err());
    }
}
