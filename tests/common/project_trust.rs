use sha2::{Digest, Sha256};
use std::path::Path;

pub fn trusted_project_instance(parent: &Path, name: &str) -> String {
    // Mirror the private PluginInstanceKey::selector format for this exact installation.
    let root = parent.canonicalize().unwrap();
    #[cfg(windows)]
    let path: Vec<u8> = {
        use std::os::windows::ffi::OsStrExt;
        root.as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect()
    };
    #[cfg(not(windows))]
    let path = root.as_os_str().as_encoded_bytes();
    let mut hash = Sha256::new();
    hash.update(b"aleph/plugin-instance/v1\0");
    for field in [&path[..], name.as_bytes()] {
        hash.update((field.len() as u64).to_le_bytes());
        hash.update(field);
    }
    let digest = hex::encode(hash.finalize());
    format!("[instances.\"p:{digest}\"]\ntrusted = true\nenabled = true\n")
}
