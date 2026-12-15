use super::*;

#[test]
fn archive_marker_matrix() {
    let db = Connection::open_in_memory().unwrap();
    migrate(&db).unwrap();
    migrate(&db).unwrap();
    for (run, root, write, enabled) in [
        ("a", "root-a", "owner@project", true),
        ("b", "root-b", "owner@personal", true),
        ("c", "root-c", "owner", false),
    ] {
        ArchiveTarget::admit(&db, run, root, write, enabled).unwrap();
        let dispatch = uuid::Uuid::new_v4().to_string();
        bind_dispatch(&db, run, "review", 1, &dispatch).unwrap();
        let child = format!("agent:reviewer:ephemeral:sub-bg-{dispatch}");
        assert!(!register(&db, "wrong-root", Some(&dispatch), None, &child, "foreign").is_ok());
        assert!(register(&db, root, Some(&dispatch), None, &child, run).unwrap());
        let grandchild = format!("agent:reviewer:ephemeral:sub-{run}");
        assert!(register(&db, root, None, Some(&child), &grandchild, &grandchild).unwrap());
        assert!(register(&db, "wrong-root", None, Some(&child), "bad", "bad").is_err());
        let info = lineage(&db, &grandchild).unwrap().unwrap();
        assert_eq!(
            (&*info.root, &*info.write_id, &*info.parent),
            (root, write, &*child)
        );
        assert_eq!(info.attempt, 1);
        if enabled {
            assert_eq!(run_state(&db, run).unwrap(), ArchiveState::Pending);
            checkpoint(&db, &child, 12, ArchiveState::Saved).unwrap();
            checkpoint(&db, &grandchild, 8, ArchiveState::Failed).unwrap();
            assert_eq!(run_state(&db, run).unwrap(), ArchiveState::Failed);
            checkpoint(&db, &grandchild, 10, ArchiveState::Saved).unwrap();
            assert_eq!(run_state(&db, run).unwrap(), ArchiveState::Saved);
        } else {
            assert_eq!(run_state(&db, run).unwrap(), ArchiveState::Disabled);
        }
    }
    for ordinary in ["ordinary", "registered-member"] {
        assert!(!register(&db, "root-a", Some(ordinary), None, ordinary, ordinary).unwrap());
        assert!(lineage(&db, ordinary).unwrap().is_none());
    }
}
