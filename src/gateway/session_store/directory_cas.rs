use super::*;
use crate::gateway::session_manager::{SessionManager, SessionManagerConfig};
use crate::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};
use crate::projects::{DirectoryBinding, SelectedDirectory, DIRECTORY_KEY};
use tempfile::TempDir;

fn file(temp: &TempDir) -> Box<dyn SessionStore> {
    Box::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: temp.path().to_owned(),
            ..Default::default()
        })
        .unwrap(),
    )
}

fn sqlite(temp: &TempDir) -> Box<dyn SessionStore> {
    Box::new(
        SessionManager::new(SessionManagerConfig {
            db_path: temp.path().join("sessions.db"),
            ..Default::default()
        })
        .unwrap(),
    )
}

fn selection(temp: &TempDir, name: &str) -> SelectedDirectory {
    SelectedDirectory {
        cwd: temp.path().join(name),
        project_root: temp.path().to_owned(),
    }
}

#[tokio::test]
async fn patches_cannot_replace_directory_fields() {
    for open in [file, sqlite] {
        let temp = TempDir::new().unwrap();
        let store = open(&temp);
        let key = SessionKey::main("patch");
        store.get_or_create(&key).await.unwrap();
        for reserved in [DIRECTORY_KEY, "project_root"] {
            let patch = SessionPatch {
                label: Some("rejected".into()),
                metadata: Some(serde_json::json!({ (reserved): null })),
                ..Default::default()
            };
            assert!(!store.patch_session(&key, &patch).await.unwrap());
            assert!(!store
                .patch_session_if_model_pin_generation_newer(&key, &patch, 1)
                .await
                .unwrap());
        }
        let meta = store.get_metadata(&key).await.unwrap().unwrap();
        assert_eq!(meta.label, None);
        let custom = meta.identity_meta.unwrap_or_default().custom;
        assert!(!custom.contains_key(DIRECTORY_KEY));
        assert!(!custom.contains_key("project_root"));
    }
}

#[tokio::test]
async fn legacy_hint_never_selects_and_late_writes_cannot_undo_switch_or_reset() {
    for open in [file, sqlite] {
        let temp = TempDir::new().unwrap();
        let store = open(&temp);
        let key = SessionKey::main("legacy");
        assert!(matches!(
            store.compare_directory(&key, 0, None).await,
            Err(SessionStoreError::NotFound(_))
        ));
        store.get_or_create(&key).await.unwrap();
        store.set_project_root(&key, Some("legacy")).await.unwrap();
        let read = store
            .get_metadata(&key)
            .await
            .unwrap()
            .unwrap()
            .identity_meta
            .unwrap()
            .custom;
        assert_eq!(read["project_root"], "legacy");
        assert_eq!(
            DirectoryBinding::from_custom(&read).unwrap(),
            DirectoryBinding::default()
        );

        let target = selection(&temp, "src");
        let selected = store
            .compare_directory(&key, 0, Some(target.clone()))
            .await
            .unwrap();
        assert_eq!(
            selected,
            DirectoryBinding {
                revision: 1,
                selection: Some(target.clone())
            }
        );
        store.set_project_root(&key, None).await.unwrap();
        drop(store);
        let store = open(&temp);
        let read = store
            .get_metadata(&key)
            .await
            .unwrap()
            .unwrap()
            .identity_meta
            .unwrap()
            .custom;
        assert_eq!(read["project_root"], target.cwd.to_string_lossy().as_ref());
        assert_eq!(DirectoryBinding::from_custom(&read).unwrap(), selected);
        let reset = store.compare_directory(&key, 1, None).await.unwrap();
        assert_eq!(
            reset,
            DirectoryBinding {
                revision: 2,
                selection: None
            }
        );
        store.set_project_root(&key, Some("late")).await.unwrap();
        assert!(matches!(
            store.compare_directory(&key, 1, Some(target)).await,
            Err(SessionStoreError::DirectoryConflict { current: 2 })
        ));
        drop(store);
        let read = open(&temp)
            .get_metadata(&key)
            .await
            .unwrap()
            .unwrap()
            .identity_meta
            .unwrap()
            .custom;
        assert!(!read.contains_key("project_root"));
        assert_eq!(DirectoryBinding::from_custom(&read).unwrap(), reset);
    }
}

#[tokio::test]
async fn one_writer_wins_and_concurrent_metadata_survives() {
    for open in [file, sqlite] {
        let temp = TempDir::new().unwrap();
        let store = open(&temp);
        let key = SessionKey::main("race");
        store.get_or_create(&key).await.unwrap();
        let other = SessionPatch {
            metadata: Some(serde_json::json!({"exec_tier":"ask"})),
            ..Default::default()
        };
        let (first, second, patch, legacy) = tokio::join!(
            store.compare_directory(&key, 0, Some(selection(&temp, "a"))),
            store.compare_directory(&key, 0, Some(selection(&temp, "b"))),
            store.patch_session(&key, &other),
            store.set_project_root(&key, Some("late")),
        );
        let winner = match (first, second) {
            (Ok(winner), Err(SessionStoreError::DirectoryConflict { current: 1 }))
            | (Err(SessionStoreError::DirectoryConflict { current: 1 }), Ok(winner)) => winner,
            results => panic!("expected one successful write and one conflict, got {results:?}"),
        };
        assert!(patch.unwrap());
        legacy.unwrap();
        let read = store
            .get_metadata(&key)
            .await
            .unwrap()
            .unwrap()
            .identity_meta
            .unwrap()
            .custom;
        assert_eq!(DirectoryBinding::from_custom(&read).unwrap(), winner);
        assert_eq!(
            read["project_root"],
            winner.selection.unwrap().cwd.to_string_lossy().as_ref()
        );
        assert_eq!(read["exec_tier"], "ask");
    }
}
