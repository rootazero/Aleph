use aleph_protocol::panel::{PANEL_MODULE_CHUNK_BYTES, PANEL_MODULE_MAX_BYTES};
use base64::{engine::general_purpose::STANDARD, Engine};
use sha2::{Digest, Sha256};

pub(super) fn verify(chunks: &[String], integrity: &str) -> bool {
    let Some(expected) = integrity
        .strip_prefix("sha256-")
        .filter(|value| value.len() == 44)
        .and_then(|value| STANDARD.decode(value).ok())
    else {
        return false;
    };
    let mut sha = Sha256::new();
    let mut size = 0;
    for chunk in chunks {
        if chunk.len() > PANEL_MODULE_CHUNK_BYTES.div_ceil(3) * 4 {
            return false;
        }
        let Ok(bytes) = STANDARD.decode(chunk) else {
            return false;
        };
        size += bytes.len();
        if bytes.is_empty()
            || bytes.len() > PANEL_MODULE_CHUNK_BYTES
            || size > PANEL_MODULE_MAX_BYTES
        {
            return false;
        }
        sha.update(bytes);
    }
    size != 0 && sha.finalize().as_slice() == expected.as_slice()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_exact_bytes_in_order() {
        let integrity = format!("sha256-{}", STANDARD.encode(Sha256::digest(b"abc")));
        let mut chunks = [STANDARD.encode(b"a"), STANDARD.encode(b"bc")];
        assert!(verify(&chunks, &integrity));
        chunks.reverse();
        assert!(!verify(&chunks, &integrity));
        assert!(!verify(&["%%%".into()], &integrity));
        assert!(!verify(&[], &integrity));
    }
}
