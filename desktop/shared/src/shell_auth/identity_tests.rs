use super::identity::{IdentityError, VerifiedRelease};

#[test]
fn shell_auth_identity_declines_unsigned_or_unofficial_release() {
    let manifest = include_bytes!("../../../nsh-shell/nsh.json");
    assert_eq!(
        VerifiedRelease::verify(manifest, &[b'A'; 88], b"archive").err(),
        Some(IdentityError::ReleaseUnverified)
    );
}
