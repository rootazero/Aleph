#![cfg(feature = "native-prefs")]

use shared_ui_logic::prefs::{
    appearance::{FontScale, Scheme},
    native::AppearanceStore,
    parse_config, ConfigAction, Edit, PanelPrefs, Surface,
};
use std::{fs, process::Command, sync::mpsc, time::Duration};

fn edit(text: &str) -> Edit {
    let ConfigAction::Edit(edit) = parse_config(text, Surface::Tui).unwrap().unwrap() else {
        panic!("expected edit for {text}");
    };
    edit
}

#[test]
fn early_tui_edit_then_panel_import() {
    let home = tempfile::tempdir().unwrap();
    fs::write(home.path().join("tui-theme"), "jade\n").unwrap();
    let store = AppearanceStore::open(home.path().into());
    let initial = store.commit(edit("/config font tui size 19")).unwrap();
    assert_eq!(initial.tui.theme.as_str(), "jade");
    store.commit(edit("/config theme desktop dark")).unwrap();
    let mut panel = PanelPrefs::default();
    panel.appearance.font_scale = FontScale::Largest;
    panel.appearance.scheme = Scheme::Light;
    let before = store.snapshot(Some(&panel)).unwrap();
    assert_eq!(before.desktop.scheme, Scheme::Dark);
    assert_eq!(before.desktop.size.unwrap().factor(), 1.4);
    assert_eq!(before.tui.size.unwrap().get(), 19);
    let after = store.commit(edit("/config font tui size 23")).unwrap();
    assert_eq!(after.desktop.size, before.desktop.size);
    assert_eq!(
        store.snapshot(Some(&panel)).unwrap().revision,
        after.revision
    );
}

#[test]
fn reset_survives_restart() {
    let home = tempfile::tempdir().unwrap();
    let store = AppearanceStore::open(home.path().into());
    fs::write(home.path().join("tui-theme"), "jade").unwrap();
    store
        .commit(edit("/config font tui family Consolas"))
        .unwrap();
    store.commit(edit("/config font tui reset")).unwrap();
    store.commit(edit("/config theme tui reset")).unwrap();
    store
        .commit(edit("/config font desktop size system"))
        .unwrap();
    let mut legacy = PanelPrefs::default();
    legacy.appearance.font_scale = FontScale::Large;
    let after = AppearanceStore::open(home.path().into())
        .snapshot(Some(&legacy))
        .unwrap();
    assert_eq!(after.tui.family, None);
    assert_eq!(after.tui.theme.as_str(), "amber");
    assert_eq!(after.desktop.size, None);
}

#[test]
fn concurrent_processes_keep_both_targets() {
    if let Some(home) = std::env::var_os("ALEPH_STORE_CHILD_ROOT") {
        let store = AppearanceStore::open(home.into());
        let target = std::env::var("ALEPH_STORE_CHILD_TARGET").unwrap();
        for size in 10..=20 {
            store
                .commit(edit(&format!("/config font {target} size {size}")))
                .unwrap();
        }
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let mut children = ["desktop", "tui"].map(|target| {
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "concurrent_processes_keep_both_targets"])
            .env("ALEPH_STORE_CHILD_TARGET", target)
            .env("ALEPH_STORE_CHILD_ROOT", home.path())
            .spawn()
            .unwrap()
    });
    for child in &mut children {
        assert!(child.wait().unwrap().success());
    }
    let snapshot = AppearanceStore::open(home.path().into())
        .snapshot(None)
        .unwrap();
    assert_eq!(snapshot.desktop.size.unwrap().factor(), 1.25);
    assert_eq!(snapshot.tui.size.unwrap().get(), 20);
    assert!(snapshot.revision >= 22);
}

#[test]
fn invalid_file_is_preserved() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("appearance-v1.json");
    let store = AppearanceStore::open(home.path().into());
    for invalid in ["{", "[]", r#"{"revision":"oops"}"#, r#"{"tui":[]}"#] {
        fs::write(&path, invalid).unwrap();
        assert!(store.snapshot(None).is_err());
        assert!(store.commit(edit("/config theme tui reset")).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
    }
    assert!(AppearanceStore::open(path).snapshot(None).is_err());
}

#[test]
fn malformed_fields_are_isolated_and_extensions_survive() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("appearance-v1.json");
    fs::write(&path, r#"{"revision":4,"desktop":{"size":900,"scheme":"dark","extra":42},"tui":{"size":17},"future":[2]}"#).unwrap();
    let store = AppearanceStore::open(home.path().into());
    let read = store.snapshot(None).unwrap();
    assert!(read.desktop.size.is_none());
    assert!(!read.warnings.is_empty());
    assert_eq!(read.desktop.scheme, Scheme::Dark);
    assert_eq!(read.tui.size.unwrap().get(), 17);
    store.commit(edit("/config font desktop size 14")).unwrap();
    let raw: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(raw["desktop"]["extra"], 42);
    assert_eq!(raw["future"][0], 2);
}

#[test]
fn lock_failure_preserves_existing_preferences() {
    let home = tempfile::tempdir().unwrap();
    let store = AppearanceStore::open(home.path().into());
    store.commit(edit("/theme jade")).unwrap();
    let path = home.path().join("appearance-v1.json");
    let original = fs::read(&path).unwrap();
    let lock = home.path().join("appearance-v1.lock");
    fs::remove_file(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    assert!(store.commit(edit("/theme tide")).is_err());
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn watch_survives_atomic_replace() {
    let home = tempfile::tempdir().unwrap();
    let store = AppearanceStore::open(home.path().into());
    let (tx, rx) = mpsc::channel();
    let reader = AppearanceStore::open(home.path().into());
    let _watch = store
        .watch(move || {
            if let Ok(snapshot) = reader.snapshot(None) {
                let _ = tx.send(snapshot.revision);
            }
        })
        .unwrap();
    for size in [17, 18] {
        let saved = store
            .commit(edit(&format!("/config font tui size {size}")))
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while rx
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .unwrap()
            < saved.revision
        {}
        assert_eq!(store.snapshot(None).unwrap().tui.size.unwrap().get(), size);
    }
}
