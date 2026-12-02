use std::{fs, path::Path};

use aleph_skills_provider::Catalog;
use aleph_skills_provider_ipc::{
    ObservationKey, RootLayout, RootSpec, WireError, WirePath,
    domain::{PluginId, SkillSource},
};

fn key(scope: &str) -> ObservationKey {
    ObservationKey {
        scope: scope.into(),
        input_revision: 1,
    }
}

fn root(id: &str, path: &Path, source: SkillSource) -> RootSpec {
    RootSpec {
        id: id.into(),
        path: path.to_path_buf().into(),
        layout: RootLayout::Directory,
        source,
        optional: false,
    }
}

fn skill(dir: &Path, name: &str, body: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: demo\n---\n{body}\n"),
    )
    .unwrap();
}

#[test]
fn scoped_collision_and_stale_body_ticket() {
    let tmp = tempfile::tempdir().unwrap();
    let global = tmp.path().join("global");
    let workspace = tmp.path().join("workspace");
    let later = tmp.path().join("later");
    let plugin = tmp.path().join("directory-name");
    skill(&global, "same", "Global");
    skill(&workspace.join("bundle"), "same", "Workspace");
    skill(&later, "same", "Later");
    skill(&plugin, "plugin-skill", "Plugin");
    fs::write(workspace.join("bundle/example.txt"), "Example").unwrap();
    let plugin_source = SkillSource::Plugin(PluginId::new("registered-id"));
    let roots = [
        root("global", &global, SkillSource::Global),
        root("workspace", &workspace, SkillSource::Workspace),
        root("later", &later, SkillSource::Workspace),
        root("plugin", &plugin, plugin_source.clone()),
    ];
    let mut catalog = Catalog::default();
    let obs = catalog.observe(key("one"), &roots).unwrap();
    assert!(obs.complete);
    assert_eq!(obs.entries.len(), 2);
    assert!(
        obs.entries
            .iter()
            .any(|entry| entry.metadata.source == plugin_source)
    );
    let winner = obs
        .entries
        .iter()
        .find(|entry| entry.metadata.id.as_str() == "same")
        .unwrap();
    assert_eq!(winner.ticket.root_id, "workspace");
    let doc = catalog.read(&winner.ticket).unwrap();
    doc.validate(winner).unwrap();
    assert!(doc.source_text.contains("Workspace"));
    let resource = WirePath::from(std::path::PathBuf::from("example.txt"));
    assert_eq!(doc.resources, [resource.clone()]);
    assert_eq!(
        catalog.read_resource(&winner.ticket, &resource).unwrap(),
        "Example"
    );
    assert_eq!(
        catalog.read_resource(
            &winner.ticket,
            &WirePath::from(std::path::PathBuf::from("../outside.txt"))
        ),
        Err(WireError::InvalidPath)
    );
    let other = catalog.observe(key("two"), &roots[..1]).unwrap();
    assert_eq!(other.entries[0].ticket.root_id, "global");
    assert!(catalog.read(&winner.ticket).is_ok());
    skill(&workspace.join("bundle"), "same", "Changed");
    assert_eq!(catalog.read(&winner.ticket), Err(WireError::StaleTicket));
    assert_eq!(
        catalog.read_resource(&winner.ticket, &resource),
        Err(WireError::StaleTicket)
    );
    let fresh = catalog.observe(key("one"), &roots).unwrap();
    assert_ne!(
        fresh
            .entries
            .iter()
            .find(|entry| entry.metadata.id.as_str() == "same")
            .unwrap()
            .ticket,
        winner.ticket
    );
}

#[test]
fn root_failure_never_becomes_complete() {
    let tmp = tempfile::tempdir().unwrap();
    let good = tmp.path().join("good");
    let bad = tmp.path().join("bad");
    skill(&good.join("valid"), "valid", "Good");
    fs::create_dir(good.join("invalid")).unwrap();
    fs::write(good.join("invalid/SKILL.md"), "invalid frontmatter").unwrap();
    fs::create_dir(&bad).unwrap();
    let mut optional = root("optional", &tmp.path().join("missing"), SkillSource::Global);
    optional.optional = true;
    let roots = [
        root("good", &good, SkillSource::Global),
        root("bad", &bad, SkillSource::Global),
        optional,
    ];
    let mut catalog = Catalog::default();
    let complete = catalog.observe(key("one"), &roots).unwrap();
    assert!(complete.complete);
    assert_eq!(complete.issues.len(), 1);
    assert!(matches!(
        complete.issues[0].error,
        WireError::InvalidManifest(_)
    ));
    let ticket = &complete.entries[0].ticket;
    fs::remove_dir(&bad).unwrap();
    fs::write(&bad, "not a directory").unwrap();
    skill(&good.join("new"), "new", "Changed");
    let incomplete = catalog.observe(key("one"), &roots).unwrap();
    assert!(!incomplete.complete);
    assert!(
        incomplete
            .issues
            .iter()
            .any(|issue| matches!(issue.error, WireError::UnreadableRoot(_)))
    );
    assert!(catalog.read(ticket).is_ok());
    let new = incomplete
        .entries
        .iter()
        .find(|entry| entry.metadata.id.as_str() == "new")
        .unwrap();
    assert_eq!(catalog.read(&new.ticket), Err(WireError::StaleTicket));
}
