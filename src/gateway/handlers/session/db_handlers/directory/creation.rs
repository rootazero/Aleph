//! One-use confirmation for exactly one child of a pinned directory.
use cap_std::fs::Dir;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

#[derive(PartialEq, Eq)]
pub(super) struct Target {
    pub user: String,
    pub key: String,
    pub revision: u64,
    pub path: PathBuf,
}
struct Pending {
    target: Target,
    parent: Dir,
    expires: Instant,
}
static PENDING: LazyLock<Mutex<HashMap<String, Pending>>> = LazyLock::new(Default::default);

fn open(path: &Path) -> Option<Dir> {
    Dir::open_ambient_dir(path.parent()?, cap_std::ambient_authority()).ok()
}

pub(super) fn offer(target: Target) -> Option<String> {
    let parent = open(&target.path)?;
    if parent
        .symlink_metadata(target.path.file_name()?)
        .err()
        .map(|e| e.kind())
        != Some(std::io::ErrorKind::NotFound)
    {
        return None;
    }
    let mut offers = PENDING.lock().ok()?;
    let now = Instant::now();
    offers.retain(|_, p| {
        p.expires > now && (p.target.key != target.key || p.target.user != target.user)
    });
    if offers.len() >= 128 {
        return None;
    }
    let token = uuid::Uuid::new_v4().to_string();
    offers.insert(
        token.clone(),
        Pending {
            target,
            parent,
            expires: now + Duration::from_secs(120),
        },
    );
    Some(token)
}

pub(super) fn create(token: &str, target: &Target) -> Result<(), &'static str> {
    let pending = PENDING
        .lock()
        .ok()
        .and_then(|mut offers| offers.remove(token))
        .ok_or("confirmation_expired")?;
    if pending.target != *target || pending.expires <= Instant::now() {
        return Err("confirmation_expired");
    }
    let pinned = same_file::Handle::from_file(
        pending
            .parent
            .try_clone()
            .map_err(|_| "unavailable")?
            .into_std_file(),
    )
    .map_err(|_| "unavailable")?;
    let unchanged = || {
        open(&target.path)
            .and_then(|p| same_file::Handle::from_file(p.into_std_file()).ok())
            .is_some_and(|p| p == pinned)
    };
    if !unchanged() {
        return Err("parent_changed");
    }
    pending
        .parent
        .create_dir(target.path.file_name().ok_or("invalid_path")?)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => "already_exists",
            std::io::ErrorKind::PermissionDenied => "permission_denied",
            _ => "create_failed",
        })?;
    if !unchanged() {
        return Err("created_but_not_selected");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn directory_cas_confirmation_pins_parent_and_is_one_shot() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("parent");
        std::fs::create_dir(&parent).unwrap();
        let target = || Target {
            key: "test".into(),
            user: "alice".into(),
            revision: 3,
            path: parent.join("new"),
        };
        let token = offer(target()).unwrap();
        let old = tmp.path().join("old");
        #[cfg(windows)]
        {
            // cap-std pins the directory without FILE_SHARE_DELETE until revocation.
            let error = std::fs::rename(&parent, &old).unwrap_err();
            assert_eq!(error.raw_os_error(), Some(32));
            let replacement = offer(target()).unwrap();
            assert_eq!(create(&token, &target()), Err("confirmation_expired"));
            assert_eq!(
                create(
                    &replacement,
                    &Target {
                        revision: 4,
                        ..target()
                    }
                ),
                Err("confirmation_expired")
            );
        }
        std::fs::rename(&parent, &old).unwrap();
        std::fs::create_dir(&parent).unwrap();
        #[cfg(windows)]
        assert_eq!(create(&token, &target()), Err("confirmation_expired"));
        #[cfg(not(windows))]
        assert_eq!(create(&token, &target()), Err("parent_changed"));
        assert!(!parent.join("new").exists());
        assert!(!tmp.path().join("old/new").exists());
        let token = offer(target()).unwrap();
        create(&token, &target()).unwrap();
        assert_eq!(create(&token, &target()), Err("confirmation_expired"));
        assert!(offer(target()).is_none());
    }
}
