use super::*;
use crate::gateway::caller_identity::CALLER_ROLE;
use crate::projects::roster::TEST_GUARD;
use aleph_protocol::worktrees::{OperationId, ProjectId, WorktreeState};
use rusqlite::Connection;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    workspace: PathBuf,
    db: PathBuf,
    project: ProjectId,
}

impl Fixture {
    fn new(relative: &str) -> Self {
        Self::init(relative, false)
    }

    fn init(relative: &str, loose_refs: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("中文 项目");
        let workspace = root.join(relative);
        fs::create_dir_all(&workspace).unwrap();
        if loose_refs {
            git(&root, &["init", "--ref-format=files", "-b", "main"]);
        } else {
            git(&root, &["init", "-b", "main"]);
        }
        git(&root, &["config", "user.name", "Test"]);
        git(&root, &["config", "user.email", "test@example.org"]);
        fs::write(workspace.join("file"), "original").unwrap();
        let db = dir.path().join("projects.db");
        let store = ProjectStore::new(Connection::open(&db).unwrap());
        store.create_schema().unwrap();
        let project = store
            .create("test", Some("alice"), Some(&workspace))
            .unwrap();
        Self {
            _dir: dir,
            root,
            workspace,
            db,
            project: ProjectId(project.id),
        }
    }

    fn commit(&self) {
        git(&self.root, &["add", "."]);
        git(&self.root, &["commit", "-m", "initial"]);
    }

    fn service(&self) -> WorktreeService {
        let store = ProjectStore::new(Connection::open(&self.db).unwrap());
        store.create_schema().unwrap();
        WorktreeService::new(Arc::new(store))
    }

    fn input(&self, op: &str) -> CreateWorktree {
        CreateWorktree {
            project_id: self.project.clone(),
            operation_id: OperationId(op.into()),
            title: "登录 test".into(),
            description: None,
            base_ref: None,
            branch: None,
            path: None,
            merge_target: None,
        }
    }
}

fn run_test(test: impl std::future::Future<Output = ()>) {
    let _guard = TEST_GUARD.lock().unwrap_or_else(|e| e.into_inner());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(CALLER_ROLE.scope(Some("operator".into()), test));
}

#[test]
fn worktree_refresh_checks_ownership_without_creating() {
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let service = f.service();
        let pending = service.reserve("alice", &f.input("pending")).await.unwrap();
        service.refresh("alice", &pending.id).await.unwrap();
        assert!(!Path::new(&pending.path).exists());
        for defect in ["branch", "moved", "marker"] {
            let tree = service.create("alice", f.input(defect)).await.unwrap();
            let root = Path::new(&tree.path);
            match defect {
                "branch" => {
                    git(root, &["switch", "-c", "external"]);
                }
                "moved" => fs::rename(root, f.root.join("moved")).unwrap(),
                _ => fs::write(
                    Path::new(&git(root, &["rev-parse", "--git-dir"])).join("aleph-worktree"),
                    "foreign",
                )
                .unwrap(),
            }
            assert_eq!(
                service.refresh("bob", &tree.id).await,
                Err(WorktreeError::Forbidden)
            );
            assert_eq!(
                service.store.worktree(&tree.id).unwrap().state,
                WorktreeState::Ready
            );
            let frozen = service.refresh("alice", &tree.id).await.unwrap();
            assert_eq!(frozen.state, WorktreeState::NeedsAttention);
            assert!(terminal_workspace(
                &service.store,
                "alice",
                &tree.id,
                authz::WorktreeAction::Terminal
            )
            .is_err());
        }
    });
}

#[test]
fn worktree_rename_checks_owner_revision_and_receipt() {
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let service = f.service();
        service.store.add_member(&f.project.0, "bob").unwrap();
        let tree = service.create("bob", f.input("create")).await.unwrap();
        let mut request = RenameWorktree {
            id: tree.id.clone(),
            revision: tree.revision,
            operation_id: OperationId("rename".into()),
            title: "新标题".into(),
        };
        assert_eq!(
            service.rename("alice", &request).await,
            Err(WorktreeError::Forbidden)
        );
        let renamed = service.rename("bob", &request).await.unwrap();
        assert_eq!(renamed.title, request.title);
        assert_eq!(renamed.path, tree.path);
        assert_eq!(renamed.branch, tree.branch);
        assert_eq!(renamed.revision.0, tree.revision.0 + 1);
        assert_eq!(service.rename("bob", &request).await.unwrap(), renamed);
        request.title = "another".into();
        assert_eq!(
            service.rename("bob", &request).await,
            Err(WorktreeError::Conflict)
        );
        request.operation_id = OperationId("stale".into());
        assert_eq!(
            service.rename("bob", &request).await,
            Err(WorktreeError::Conflict)
        );
    });
}

#[cfg(unix)]
#[test]
fn worktree_refresh_ignores_non_utf8_checkout() {
    use std::os::unix::ffi::OsStrExt;
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let service = f.service();
        let tree = service.create("alice", f.input("create")).await.unwrap();
        let other = f.root.join("other");
        git(&f.root, &["worktree", "add", "-b", "other", "other"]);
        let admin = git(&other, &["rev-parse", "--git-dir"]);
        // A foreign admin record can contain bytes unsupported on the host volume.
        let mut record = f.root.as_os_str().as_bytes().to_vec();
        record.extend_from_slice(b"/other-\xff/.git\n");
        fs::write(Path::new(&admin).join("gitdir"), record).unwrap();
        assert!(super::git::worktree_list(&f.root)
            .await
            .unwrap()
            .contains(&255));
        assert_eq!(service.refresh("alice", &tree.id).await.unwrap(), tree);
    });
}

#[test]
fn worktree_create_five() {
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let exclude = f.root.join(".git/info/exclude");
        fs::write(&exclude, b"# keep").unwrap();
        let service = f.service();
        let create = |op| service.create("alice", f.input(op));
        let (a, b, c, d, e) = tokio::join!(
            create("a"),
            create("b"),
            create("c"),
            create("d"),
            create("e")
        );
        let mut distinct_paths = HashSet::new();
        for result in [a, b, c, d, e] {
            let tree = result.unwrap();
            assert_eq!(tree.state, WorktreeState::Ready, "{tree:?}");
            assert_eq!(tree.merge_target.as_deref(), Some("refs/heads/main"));
            let path = Path::new(&tree.path);
            assert!(path.starts_with(f.root.join(".worktrees")));
            assert_eq!(
                tree.branch,
                format!(
                    "refs/heads/task/{}",
                    path.file_name().unwrap().to_str().unwrap()
                )
            );
            assert_eq!(git(path, &["symbolic-ref", "HEAD"]), tree.branch);
            fs::write(path.join("file"), &tree.id.0).unwrap();
            distinct_paths.insert(tree.path);
        }
        assert_eq!(distinct_paths.len(), 5);
        drop(service);
        assert!(distinct_paths
            .iter()
            .all(|p| Path::new(p).join("file").exists()));
        assert_eq!(
            fs::read_to_string(exclude).unwrap(),
            "# keep\n/.worktrees/\n"
        );
        let root_status = git(&f.root, &["status", "--porcelain"]);
        assert!(root_status.is_empty());
    });
}

#[test]
fn worktree_create_recovery() {
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let input = f.input("same");
        let one = f.service();
        let two = f.service();
        let (a, b) = tokio::join!(
            one.create("alice", input.clone()),
            two.create("alice", input.clone())
        );
        let tree = a.unwrap();
        assert_eq!(tree, b.unwrap());
        assert_eq!(tree.state, WorktreeState::Ready);
        let mut changed = input.clone();
        changed.description = Some("different".into());
        assert_eq!(
            one.create("alice", changed).await,
            Err(WorktreeError::Conflict)
        );
        git(&f.root, &["commit", "--allow-empty", "-m", "move"]);
        assert_eq!(
            f.service().create("alice", input.clone()).await.unwrap(),
            tree
        );
        let interrupted = f.input("interrupted");
        let reserved = one.reserve("alice", &interrupted).await.unwrap();
        git(
            &f.root,
            &[
                "worktree",
                "add",
                "--lock",
                "--reason",
                &format!("aleph:{}", reserved.id.0),
                "-b",
                reserved.branch.strip_prefix("refs/heads/").unwrap(),
                "--",
                git::worktree_argument(&f.root, &reserved.path),
                &reserved.base_commit,
            ],
        );
        drop((one, two));
        for _ in 0..3 {
            let recovered = f
                .service()
                .create("alice", interrupted.clone())
                .await
                .unwrap();
            assert_eq!(recovered.state, WorktreeState::Ready, "{recovered:?}");
            assert_eq!(recovered.id, reserved.id);
        }
        let service = f.service();
        let occupied = service
            .reserve("alice", &f.input("occupied"))
            .await
            .unwrap();
        fs::create_dir(&occupied.path).unwrap();
        let unknown = service.reconcile("alice", &occupied.id).await.unwrap();
        assert_eq!(unknown.state, WorktreeState::NeedsAttention);
        assert!(Path::new(&occupied.path)
            .read_dir()
            .unwrap()
            .next()
            .is_none());
        git(Path::new(&tree.path), &["switch", "-c", "other"]);
        assert_eq!(
            service.reconcile("alice", &tree.id).await.unwrap().state,
            WorktreeState::NeedsAttention
        );
        assert!(service.reconcile("bob", &tree.id).await.is_err());
    });
}

#[test]
fn worktree_pty_ownership_rechecks_full_repository_and_binding() {
    run_test(async {
        let f = Fixture::new("app");
        f.commit();
        let service = f.service();
        let root = service
            .store
            .create("whole", Some("bob"), Some(&f.root))
            .unwrap();
        service.store.add_member(&root.id, "alice").unwrap();
        let tree = service.create("alice", f.input("pty")).await.unwrap();
        let check = |action| terminal_workspace(&service.store, "alice", &tree.id, action);
        for action in [authz::WorktreeAction::Read, authz::WorktreeAction::Terminal] {
            assert!(check(action).is_ok());
            assert!(service.store.remove_member(&root.id, "alice").unwrap());
            assert!(authz::authorize_worktree("alice", &tree, action, &service.store).is_ok());
            assert_eq!(check(action).unwrap_err(), WorktreeError::Forbidden);
            service.store.add_member(&root.id, "alice").unwrap();
        }
        service
            .store
            .bind_workspace(&f.project.0, Some(&f.root))
            .unwrap();
        assert_eq!(
            check(authz::WorktreeAction::Read).unwrap_err(),
            WorktreeError::Conflict
        );
    });
}

#[test]
fn worktree_create_subdirectory() {
    run_test(async {
        let f = Fixture::new("apps/中 [a] !");
        git(&f.root, &["commit", "--allow-empty", "-m", "before app"]);
        git(&f.root, &["tag", "before-app"]);
        f.commit();
        let service = f.service();
        let input = f.input("nested");
        assert_eq!(
            CALLER_ROLE
                .scope(None, service.create("alice", input.clone()))
                .await,
            Err(WorktreeError::Forbidden)
        );
        assert_eq!(
            service.create("alice", input.clone()).await,
            Err(WorktreeError::Forbidden)
        );
        service
            .store
            .create("whole", Some("alice"), Some(&f.root))
            .unwrap();
        let mut missing = input.clone();
        missing.base_ref = Some("before-app".into());
        assert_eq!(
            service.create("alice", missing).await,
            Err(WorktreeError::InvalidRequest)
        );
        let tree = service.create("alice", input).await.unwrap();
        assert_eq!(tree.state, WorktreeState::Ready, "{tree:?}");
        assert!(Path::new(&tree.path).starts_with(f.workspace.join(".worktrees")));
        assert_eq!(
            service.task_directory("alice", &tree.id).await.unwrap().cwd,
            Path::new(&tree.path).join("apps/中 [a] !")
        );
        let [WorktreeResource::Session(key)] = tree.resources.as_slice() else {
            panic!("missing session")
        };
        let run = service
            .session_root("alice", &key.0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            run.selection.cwd,
            Path::new(&tree.path).join("apps/中 [a] !")
        );
        let root_status = git(&f.root, &["status", "--porcelain"]);
        assert!(root_status.is_empty());
        #[cfg(unix)]
        {
            let path = Path::new(&tree.path);
            fs::rename(path, path.with_extension("moved")).unwrap();
            std::os::unix::fs::symlink(&f.root, path).unwrap();
            assert_eq!(
                service.reconcile("alice", &tree.id).await.unwrap().state,
                WorktreeState::NeedsAttention
            );
            assert!(service.task_directory("alice", &tree.id).await.is_err());
            assert!(service.session_root("alice", &key.0).await.is_err());
        }
    });
}

#[test]
fn worktree_create_preflight() {
    run_test(async {
        let f = Fixture::new("");
        let service = f.service();
        let input = f.input("retry");
        assert_eq!(
            service.create("alice", input.clone()).await,
            Err(WorktreeError::InvalidRequest)
        );
        f.commit();
        let original = git(&f.root, &["rev-parse", "HEAD"]);
        git(&f.root, &["tag", "v1"]);
        let mut invalid = input.clone();
        invalid.branch = Some("main".into());
        assert_eq!(
            service.create("alice", invalid).await,
            Err(WorktreeError::Conflict)
        );
        for branch in ["-b", "bad..name", "refs/tags/no"] {
            let mut invalid = input.clone();
            invalid.branch = Some(branch.into());
            assert_eq!(
                service.create("alice", invalid).await,
                Err(WorktreeError::InvalidRequest)
            );
        }
        let mut invalid = input.clone();
        invalid.base_ref = Some("unknown".into());
        assert_eq!(
            service.create("alice", invalid).await,
            Err(WorktreeError::InvalidRequest)
        );
        let parent = f.root.join(".worktrees");
        assert!(!parent.exists());
        fs::create_dir(&parent).unwrap();
        fs::write(parent.join("tracked"), "owned").unwrap();
        git(&f.root, &["add", "-f", ".worktrees/tracked"]);
        assert_eq!(
            service.create("alice", input.clone()).await,
            Err(WorktreeError::Conflict)
        );
        git(&f.root, &["commit", "-m", "tracked"]);
        assert_eq!(
            service.create("alice", input.clone()).await,
            Err(WorktreeError::Conflict)
        );
        let custom = f.root.parent().unwrap().join("任务 根");
        fs::create_dir(&custom).unwrap();
        // Construct the traversal literally: pushing onto a verbatim Windows path folds `..`.
        let traversal = format!("{}/../任务 根", custom.display());
        for bad in [
            PathBuf::from("relative"),
            PathBuf::from(traversal),
            f.root.join(".git"),
        ] {
            let mut invalid = input.clone();
            invalid.path = Some(bad.to_str().unwrap().into());
            assert_eq!(
                service.create("alice", invalid).await,
                Err(WorktreeError::InvalidRequest)
            );
        }
        let exclude = f.root.join(".git/info/exclude");
        let old = fs::read(&exclude).unwrap();
        let mut custom_input = input;
        custom_input.path = Some(custom.to_str().unwrap().into());
        custom_input.base_ref = Some("v1".into());
        custom_input.branch = Some("custom".into());
        let tree = service.create("alice", custom_input).await.unwrap();
        assert_eq!(tree.state, WorktreeState::Ready, "{tree:?}");
        assert_eq!(tree.base_commit, original);
        assert_eq!(tree.base_ref, "refs/tags/v1");
        assert_eq!(tree.merge_target, None);
        assert_eq!(tree.branch, "refs/heads/custom");
        assert_eq!(Path::new(&tree.path).parent(), Some(custom.as_path()));
        assert_eq!(fs::read(exclude).unwrap(), old);
        assert_eq!(fs::read_to_string(parent.join("tracked")).unwrap(), "owned");
    });
}

async fn assert_branch_conflict(f: &Fixture, service: &WorktreeService, input: CreateWorktree) {
    let exclude = f.root.join(".git/info/exclude");
    let old = fs::read(&exclude).unwrap();
    assert_eq!(
        service.create("alice", input.clone()).await,
        Err(WorktreeError::Conflict),
        "{:?}",
        input.branch
    );
    assert!(service
        .store
        .replay_creation("alice", &input)
        .unwrap()
        .is_none());
    assert_eq!(fs::read(&exclude).unwrap(), old);
    assert!(!f.root.join(".worktrees").exists());
}

#[test]
fn worktree_create_branch_hierarchy_conflicts() {
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        git(&f.root, &["branch", "task"]);
        git(&f.root, &["branch", "feature/x"]);
        git(&f.root, &["pack-refs", "--all"]);
        let service = f.service();
        let mut parent = f.input("parent");
        parent.branch = Some("refs/heads/feature".into());
        for input in [f.input("child"), parent] {
            assert_branch_conflict(&f, &service, input).await;
        }
        let mut sibling = f.input("sibling");
        sibling.branch = Some("feature/xy".into());
        assert_eq!(
            service.create("alice", sibling).await.unwrap().state,
            WorktreeState::Ready
        );
    });
}

#[test]
fn worktree_create_branch_case_on_ref_volume() {
    run_test(async {
        for (existing, requested, packed) in [
            ("Task", None, false),
            ("Task", Some("task"), false),
            ("Feature/Child", Some("feature"), false),
            ("Feature/Child", Some("feature/child/new"), false),
            ("Task", None, true),
            ("Feature/Child", Some("feature"), true),
        ] {
            let f = Fixture::init("", true);
            f.commit();
            git(
                &f.root,
                &["config", "core.logAllRefUpdates", &packed.to_string()],
            );
            git(&f.root, &["branch", existing]);
            let heads = f.root.join(".git/refs/heads");
            assert!(heads.join(existing).is_file());
            assert_eq!(
                f.root.join(".git/logs/refs/heads").join(existing).is_file(),
                packed
            );
            let insensitive = heads.join(existing.to_ascii_lowercase()).is_file();
            // The working tree's ignorecase setting need not describe the ref volume.
            git(
                &f.root,
                &[
                    "config",
                    "core.ignorecase",
                    if insensitive { "false" } else { "true" },
                ],
            );
            if packed {
                git(&f.root, &["pack-refs", "--all"]);
                assert!(!heads.join(existing).exists());
            }
            let service = f.service();
            let mut input = f.input("case");
            input.branch = requested.map(str::to_owned);
            if insensitive {
                assert_branch_conflict(&f, &service, input).await;
            } else {
                let tree = service.create("alice", input).await.unwrap();
                assert_eq!(tree.state, WorktreeState::Ready, "{tree:?}");
            }
        }
    });
}

#[cfg(unix)]
#[test]
fn worktree_create_branch_non_utf8_sibling() {
    run_test(async {
        let f = Fixture::init("", true);
        f.commit();
        // A packed ref can contain bytes that the local filesystem rejects in filenames.
        let mut packed = git(&f.root, &["rev-parse", "HEAD"]).into_bytes();
        packed.extend_from_slice(b" refs/heads/team/\xff\n");
        fs::write(f.root.join(".git/packed-refs"), packed).unwrap();
        let service = f.service();
        let mut parent = f.input("parent");
        parent.branch = Some("team".into());
        assert_branch_conflict(&f, &service, parent).await;
        let mut sibling = f.input("sibling");
        sibling.branch = Some("team/valid".into());
        let tree = service.create("alice", sibling).await.unwrap();
        assert_eq!(tree.state, WorktreeState::Ready, "{tree:?}");
    });
}

#[test]
fn worktree_create_unknown_ownership() {
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let service = f.service();
        let input = f.input("external");
        let reserved = service.reserve("alice", &input).await.unwrap();
        git(
            &f.root,
            &[
                "worktree",
                "add",
                "-b",
                reserved.branch.strip_prefix("refs/heads/").unwrap(),
                "--",
                git::worktree_argument(&f.root, &reserved.path),
                &reserved.base_commit,
            ],
        );
        for _ in 0..2 {
            let tree = f.service().create("alice", input.clone()).await.unwrap();
            assert_eq!(tree.state, WorktreeState::NeedsAttention);
            assert_eq!(tree.id, reserved.id);
            assert!(Path::new(&tree.path).join("file").is_file());
        }
        let tree = service.create("alice", f.input("commits")).await.unwrap();
        let path = Path::new(&tree.path);
        git(path, &["commit", "--allow-empty", "-m", "task commit"]);
        assert_eq!(
            service.reconcile("alice", &tree.id).await.unwrap().state,
            WorktreeState::Ready
        );
        let admin = crate::projects::directory::linked_git_admin(&path.join(".git"), true).unwrap();
        fs::remove_file(admin.join("gitdir")).unwrap();
        assert_eq!(
            service.reconcile("alice", &tree.id).await.unwrap().state,
            WorktreeState::NeedsAttention
        );
        assert!(path.join("file").is_file());
    });
}

#[cfg(unix)]
fn link_directory(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(windows)]
fn ordinary_path(path: &Path) -> String {
    let path = path.to_str().unwrap();
    if let Some(share) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{share}")
    } else {
        path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
    }
}

#[cfg(windows)]
fn link_directory(target: &Path, link: &Path) {
    // Junctions do not require Developer Mode or elevated privileges.
    let output = Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/j"])
        .arg(ordinary_path(link))
        .arg(ordinary_path(target))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[cfg(any(unix, windows))]
#[test]
fn worktree_create_rejects_replaced_admin_directory() {
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let service = f.service();
        let reserved = service.reserve("alice", &f.input("pending")).await.unwrap();
        let other = f.root.parent().unwrap().join("other");
        fs::create_dir(&other).unwrap();
        let exclude = f.root.join(".git/info/exclude");
        let old = fs::read(&exclude).unwrap();
        link_directory(&other, &f.root.join(".git/worktrees"));
        let input = f.input("new");
        assert_eq!(
            service.create("alice", input.clone()).await,
            Err(WorktreeError::InvalidRequest)
        );
        assert!(service
            .store
            .replay_creation("alice", &input)
            .unwrap()
            .is_none());
        assert_eq!(
            service
                .reconcile("alice", &reserved.id)
                .await
                .unwrap()
                .state,
            WorktreeState::NeedsAttention
        );
        assert_eq!(fs::read(exclude).unwrap(), old);
        assert!(!f.root.join(".worktrees").exists());
        fs::create_dir(f.root.join(".worktrees")).unwrap();
        assert_eq!(
            git::add(&f.root, &reserved).await,
            Err(WorktreeError::InvalidRequest)
        );
        assert!(!Path::new(&reserved.path).exists());
        assert!(fs::read_dir(other).unwrap().next().is_none());
        assert_eq!(git(&f.root, &["branch", "--list"]), "* main");
    });
}

#[cfg(windows)]
#[test]
fn worktree_create_windows_absolute_parent() {
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let service = f.service();
        let parent = f.root.parent().unwrap().join("任务 根");
        fs::create_dir(&parent).unwrap();
        let mut input = f.input("ordinary");
        input.path = Some(ordinary_path(&parent));
        let mut traversal = f.input("traversal");
        traversal.path = Some(format!(r"{}\..\任务 根", ordinary_path(&parent)));
        assert_eq!(
            service.create("alice", traversal).await,
            Err(WorktreeError::InvalidRequest)
        );
        let tree = service.create("alice", input.clone()).await.unwrap();
        assert_eq!(tree.state, WorktreeState::Ready, "{tree:?}");
        assert_eq!(Path::new(&tree.path).parent(), Some(parent.as_path()));
        fs::rename(&parent, parent.with_extension("moved")).unwrap();
        link_directory(&parent.with_extension("moved"), &parent);
        input.operation_id = OperationId("replaced".into());
        assert_eq!(
            service.create("alice", input).await,
            Err(WorktreeError::InvalidRequest)
        );
        assert!(service.task_directory("alice", &tree.id).await.is_err());
    });
}

#[cfg(any(unix, windows))]
#[test]
fn worktree_create_rejects_replaced_parent() {
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let service = f.service();
        let reserved = service.reserve("alice", &f.input("pending")).await.unwrap();
        let other = f.root.parent().unwrap().join("other");
        fs::create_dir(&other).unwrap();
        link_directory(&other, &f.root.join(".worktrees"));
        assert_eq!(
            service
                .reconcile("alice", &reserved.id)
                .await
                .unwrap()
                .state,
            WorktreeState::NeedsAttention
        );
        assert_eq!(
            service.create("alice", f.input("new")).await,
            Err(WorktreeError::InvalidRequest)
        );
        assert!(fs::read_dir(other).unwrap().next().is_none());
        assert_eq!(git(&f.root, &["branch", "--list"]), "* main");
    });
}

#[test]
fn worktree_create_exclude_recovery_and_rebind() {
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let service = f.service();
        let input = f.input("retry");
        let reserved = service.reserve("alice", &input).await.unwrap();
        let exclude = f.root.join(".git/info/exclude");
        fs::remove_file(&exclude).unwrap();
        fs::create_dir(&exclude).unwrap();
        let failed = service.reconcile("alice", &reserved.id).await.unwrap();
        assert_eq!(failed.state, WorktreeState::NeedsAttention);
        assert!(failed.diagnostic.is_some());
        assert!(!Path::new(&reserved.path).exists());
        fs::remove_dir(&exclude).unwrap();
        git(&f.root, &["commit", "--allow-empty", "-m", "new base"]);
        let recovered = f.service().create("alice", input).await.unwrap();
        assert_eq!(recovered.state, WorktreeState::Ready, "{recovered:?}");
        assert_eq!(recovered.id, reserved.id);
        assert_eq!(
            git(Path::new(&recovered.path), &["rev-parse", "HEAD"]),
            reserved.base_commit
        );
        let replacement = f.root.parent().unwrap().join("replacement");
        fs::create_dir(&replacement).unwrap();
        git(&replacement, &["init"]);
        service
            .store
            .bind_workspace(&f.project.0, Some(&replacement))
            .unwrap();
        let frozen = service.reconcile("alice", &reserved.id).await.unwrap();
        assert_eq!(frozen.state, WorktreeState::NeedsAttention);
        assert!(service.task_directory("alice", &reserved.id).await.is_err());
        assert!(Path::new(&reserved.path).join("file").is_file());
        assert!(!replacement.join(".worktrees").exists());
    });
}

#[test]
fn worktree_settings_revision_replay_and_private_paths() {
    use crate::gateway::security::store::{SecurityStore, UserRole};
    use aleph_protocol::worktrees::{PreviewPort, PreviewPreset, Revision, SetWorktreeSettings};
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let service = f.service();
        let users = SecurityStore::in_memory().unwrap();
        users
            .create_user("alice", "Alice", UserRole::Member)
            .unwrap();
        users.create_user("bob", "Bob", UserRole::Member).unwrap();
        service.store.add_member(&f.project.0, "bob").unwrap();
        let parent = f.root.parent().unwrap().join("custom parent");
        fs::create_dir(&parent).unwrap();
        let mut settings = SetWorktreeSettings {
            project_id: f.project.clone(),
            expected_revision: Revision(0),
            default_parent: Some(parent.to_str().unwrap().into()),
            preview_presets: vec![PreviewPreset {
                name: "dev".into(),
                executable: "dev".into(),
                args: vec!["--port={PORT}".into()],
                cwd: ".".into(),
                port: PreviewPort::Argument {
                    placeholder: "{PORT}".into(),
                },
                readiness_path: "/ready".into(),
            }],
        };
        assert_eq!(
            service.set_settings("bob", &users, settings.clone()).await,
            Err(WorktreeError::Forbidden)
        );
        let mut bad = settings.clone();
        bad.preview_presets[0].cwd = "../other".into();
        assert_eq!(
            service.set_settings("alice", &users, bad).await,
            Err(WorktreeError::InvalidRequest)
        );
        let saved = service
            .set_settings("alice", &users, settings.clone())
            .await
            .unwrap();
        assert_eq!(saved.revision, Revision(1));
        assert_eq!(
            f.service().store.worktree_settings(&f.project).unwrap(),
            saved
        );
        assert_eq!(
            service
                .set_settings("alice", &users, settings.clone())
                .await,
            Err(WorktreeError::Conflict)
        );
        let tree = service.create("alice", f.input("saved")).await.unwrap();
        assert!(Path::new(&tree.path).starts_with(parent.canonicalize().unwrap()));
        assert!(service
            .store
            .private_worktree_paths(Some("bob"))
            .unwrap()
            .contains(&tree.path));
        assert!(service
            .store
            .private_worktree_paths(Some("alice"))
            .unwrap()
            .is_empty());
        let mut nested = f.input("nested");
        nested.path = Some(tree.path.clone());
        assert_eq!(
            service.create("bob", nested).await,
            Err(WorktreeError::Forbidden)
        );
        settings.expected_revision = saved.revision;
        settings.default_parent = None;
        service
            .set_settings("alice", &users, settings)
            .await
            .unwrap();
        assert_eq!(
            f.service().create("alice", f.input("saved")).await.unwrap(),
            tree
        );
        fs::rename(&tree.path, parent.join("moved")).unwrap();
        f.service().reconcile_startup(&users).await.unwrap();
        assert_eq!(
            service.store.worktree(&tree.id).unwrap().state,
            WorktreeState::NeedsAttention
        );
    });
}

#[test]
fn worktree_private_paths_keep_shared_git_files_visible() {
    run_test(async {
        let f = Fixture::init("", true);
        git(&f.root, &["config", "core.logAllRefUpdates", "true"]);
        f.commit();
        let service = f.service();
        service.store.add_member(&f.project.0, "bob").unwrap();
        let alice = service.create("alice", f.input("one")).await.unwrap();
        let mut input = f.input("two");
        input.branch = Some("task/custom".into());
        let bob = service.create("bob", input).await.unwrap();
        git(&f.root, &["branch", "task/shared"]);
        let admin = |tree: &WorktreeSnapshot| {
            crate::projects::directory::linked_git_admin(&Path::new(&tree.path).join(".git"), true)
                .unwrap()
                .canonicalize()
                .unwrap()
        };
        let alice_admin = admin(&alice);
        let bob_admin = admin(&bob);
        for (actor, own, other, own_admin, other_admin) in [
            ("alice", &alice, &bob, &alice_admin, &bob_admin),
            ("bob", &bob, &alice, &bob_admin, &alice_admin),
        ] {
            let paths = service.store.private_worktree_paths(Some(actor)).unwrap();
            let denied = |path: &Path| paths.iter().any(|entry| path.starts_with(entry));
            assert!(denied(&Path::new(&other.path).join("file")));
            assert!(denied(&other_admin.join("index")));
            assert!(!denied(&Path::new(&own.path).join("file")));
            assert!(!denied(&own_admin.join("index")));
            for base in [f.root.join(".git"), f.root.join(".git/logs")] {
                let directory = base.join("refs/heads/task");
                let visible = fs::read_dir(&directory)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .filter(|entry| !denied(entry))
                    .collect::<HashSet<_>>();
                assert_eq!(
                    visible,
                    HashSet::from([base.join(&own.branch), directory.join("shared")])
                );
                assert!(denied(&base.join(&other.branch)));
                assert!(denied(&base.join(format!("{}.lock", other.branch))));
            }
            for shared in [
                "file",
                ".git/config",
                ".git/HEAD",
                ".git/refs/heads/main",
                ".git/logs/HEAD",
            ] {
                assert!(!denied(&f.root.join(shared)));
            }
        }
        fs::remove_file(Path::new(&alice.path).join(".git")).unwrap();
        assert!(service
            .store
            .private_worktree_paths(Some("bob"))
            .unwrap()
            .iter()
            .any(|path| Path::new(path) == alice_admin));
    });
}

#[test]
fn worktree_unreadable_admin_directory_only_restricts_its_repository() {
    run_test(async {
        let broken = Fixture::new("");
        broken.commit();
        let service = broken.service();
        let tree = service
            .create("alice", broken.input("broken"))
            .await
            .unwrap();
        let healthy = Fixture::new("");
        healthy.commit();
        let project = service
            .store
            .create("healthy", Some("bob"), Some(&healthy.root))
            .unwrap();
        let mut input = healthy.input("healthy");
        input.project_id = ProjectId(project.id);
        let own = service.create("bob", input).await.unwrap();

        // Force read_dir to fail even when the test runs with elevated privileges.
        let common = Path::new(&tree.repository);
        let admins = common.join("worktrees");
        fs::remove_dir_all(&admins).unwrap();
        fs::write(&admins, "not a directory").unwrap();
        let paths = service.store.private_worktree_paths(Some("bob")).unwrap();
        let denied = |path: &Path| paths.iter().any(|entry| path.starts_with(entry));
        assert!(denied(&admins));
        assert!(denied(Path::new(&tree.path)));
        assert!(denied(&common.join(format!("aleph-{}.lock", tree.id.0))));
        assert!(denied(&common.join(&tree.branch)));
        assert!(!denied(&common.join("config")));
        assert!(!denied(&healthy.root.join("file")));
        assert!(!denied(&healthy.root.join(".git/worktrees")));
        assert!(!denied(&Path::new(&own.path).join("file")));
    });
}

#[test]
fn worktree_session_scope_plan_reads_without_reconciling_and_hands_off() {
    use crate::config::types::policies::{ExecTier, ToolFacts};
    use crate::extension::PermissionAction;
    use crate::tools::{plan_gate::PlanGate, turn_context::TURN_EXEC_TIER};
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let service = f.service();
        let tree = service.create("alice", f.input("plan")).await.unwrap();
        let [WorktreeResource::Session(key)] = tree.resources.as_slice() else {
            panic!("missing session")
        };
        let gate = PlanGate::new(ExecTier::Auto);
        let rule = |name, idempotent| {
            gate.tier().rule_for(ToolFacts {
                name,
                idempotent,
                requires_approval: false,
            })
        };
        let op = OperationId("after-approval".into());
        TURN_EXEC_TIER
            .scope(gate.tier(), async {
                let run = service
                    .session_root("alice", &key.0)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(rule("file_read", true), None);
                assert_eq!(rule("file_write", false), Some(PermissionAction::Deny));
                assert_eq!(rule("ask_user", false), None);
                assert_eq!(rule("scratchpad", false), None);
                assert_eq!(
                    fs::read_to_string(run.selection.cwd.join("file")).unwrap(),
                    "original"
                );
                assert_eq!(
                    service.create_session("alice", &tree.id, &op).await,
                    Err(WorktreeError::Forbidden)
                );
                assert!(service.session_root("bob", &key.0).await.is_err());
                assert_eq!(service.store.worktree(&tree.id).unwrap(), tree);
            })
            .await;
        assert!(gate.release());
        assert_eq!(rule("file_write", false), None);
        TURN_EXEC_TIER
            .scope(gate.tier(), service.create_session("alice", &tree.id, &op))
            .await
            .unwrap();
        let before = service.store.worktree(&tree.id).unwrap();
        fs::rename(&tree.path, f.root.join("moved")).unwrap();
        assert!(TURN_EXEC_TIER
            .scope(ExecTier::Plan, service.session_root("alice", &key.0))
            .await
            .is_err());
        assert_eq!(service.store.worktree(&tree.id).unwrap(), before);
    });
}

#[test]
fn worktree_session_scope() {
    use aleph_protocol::worktrees::WorktreeResource;
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let service = f.service();
        let tree = service.create("alice", f.input("tree")).await.unwrap();
        let [WorktreeResource::Session(first)] = tree.resources.as_slice() else {
            panic!("Ready must include its first session");
        };
        let run = service
            .session_root("alice", &first.0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run.selection.cwd, Path::new(&tree.path));
        assert!(service
            .session_root("alice", "agent:main:room")
            .await
            .unwrap()
            .is_none());
        assert!(service.session_root("bob", &first.0).await.is_err());
        let op = OperationId("second".into());
        let other = f.service();
        let (first_request, retry) = tokio::join!(
            service.create_session("alice", &tree.id, &op),
            other.create_session("alice", &tree.id, &op),
        );
        let second = first_request.unwrap();
        assert_eq!(retry.unwrap(), second);
        let updated = service.store.worktree(&tree.id).unwrap();
        assert_eq!(updated.revision.0, tree.revision.0 + 1);
        assert_eq!(updated.resources.len(), 2);
        assert_ne!(second, *first);
        assert_eq!(
            f.service()
                .create_session("alice", &tree.id, &op)
                .await
                .unwrap(),
            second
        );
        assert_eq!(
            f.service()
                .session_root("alice", &second.0)
                .await
                .unwrap()
                .unwrap()
                .selection,
            run.selection
        );
        let sibling = service.create("alice", f.input("other")).await.unwrap();
        assert_eq!(
            service.create_session("alice", &sibling.id, &op).await,
            Err(WorktreeError::Conflict)
        );
        assert_eq!(
            service
                .create_session("alice", &tree.id, &OperationId("tree".into()))
                .await,
            Err(WorktreeError::Conflict)
        );
        let db = Connection::open(&f.db).unwrap();
        db.execute(
            "DELETE FROM worktree_sessions WHERE session_key=?1",
            [&first.0],
        )
        .unwrap();
        assert!(service.session_root("alice", &first.0).await.is_err());
        let recovered = f.service().create("alice", f.input("tree")).await.unwrap();
        assert!(recovered
            .resources
            .contains(&WorktreeResource::Session(first.clone())));
        assert_eq!(recovered.resources.len(), 2);
        fs::rename(&tree.path, f.root.join("moved")).unwrap();
        assert!(service.session_root("alice", &second.0).await.is_err());
    });
}

#[test]
fn worktree_session_scope_child_checkout_is_pinned_and_cleaned() {
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let custom = f.root.join("custom");
        fs::create_dir(&custom).unwrap();
        let mut request = f.input("parent");
        request.path = Some(custom.to_str().unwrap().to_owned());
        let service = f.service();
        let tree = service.create("alice", request).await.unwrap();
        let [WorktreeResource::Session(key)] = tree.resources.as_slice() else {
            panic!("missing session")
        };
        let run = service
            .session_root("alice", &key.0)
            .await
            .unwrap()
            .unwrap();
        let root = &run.selection.cwd;
        assert!(git(&f.root, &["status", "--porcelain"]).is_empty());
        git(root, &["commit", "--allow-empty", "-m", "task"]);
        let commit = crate::sandbox::worktree::resolve_commit(root, "HEAD")
            .await
            .unwrap();
        git(root, &["commit", "--allow-empty", "-m", "later"]);
        let child = crate::sandbox::worktree::create_at(root, &commit, "child", None)
            .await
            .unwrap();
        let checkout = child.path().to_owned();
        assert_eq!(git(&checkout, &["rev-parse", "HEAD"]), commit);
        assert_ne!(git(root, &["rev-parse", "HEAD"]), commit);
        assert_ne!(git(&f.root, &["rev-parse", "HEAD"]), commit);
        child.cleanup().await.unwrap();
        assert!(!checkout.exists());
        assert!(root.join("file").is_file());
    });
}

#[test]
fn worktree_session_scope_rolls_back_ready_when_session_insert_fails() {
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let service = f.service();
        let db = Connection::open(&f.db).unwrap();
        let request = f.input("atomic");
        let reserved = service.reserve("alice", &request).await.unwrap();
        db.execute_batch("CREATE TRIGGER fail_session BEFORE INSERT ON worktree_sessions BEGIN SELECT RAISE(ABORT, 'session unavailable'); END;").unwrap();
        assert_eq!(
            service.create("alice", request.clone()).await,
            Err(WorktreeError::Storage)
        );
        assert_eq!(service.store.worktree(&reserved.id).unwrap(), reserved);
        db.execute_batch("DROP TRIGGER fail_session").unwrap();
        let recovered = f.service().create("alice", request).await.unwrap();
        assert_eq!(recovered.id, reserved.id);
        assert_eq!(recovered.state, WorktreeState::Ready);
        assert_eq!(recovered.resources.len(), 1);
    });
}

#[cfg(target_os = "macos")]
#[test]
fn worktree_changes_matrix_after_wasm_load() {
    use crate::extension::runtime::wasm::{tests::guest_fixture, WasmRuntime};
    let tmp = tempfile::tempdir().unwrap();
    let manifest =
        guest_fixture::manifest_with_guest(tmp.path(), "review", guest_fixture::PAYLOAD_A);
    WasmRuntime::preflight_module(&manifest).unwrap();
    let mut runtime = WasmRuntime::new();
    runtime.load_plugin(&manifest).unwrap();
    worktree_changes_matrix();
}

#[test]
fn worktree_changes_matrix() {
    use aleph_protocol::worktrees::{ChangeScope::*, WorktreeChanges, WorktreeDiff};
    run_test(async {
        let f = Fixture::new("");
        fs::write(f.root.join("old"), "rename only\n").unwrap();
        fs::write(f.root.join("gone"), "delete me\n").unwrap();
        f.commit();
        let service = f.service();
        let tree = service.create("alice", f.input("review")).await.unwrap();
        let root = Path::new(&tree.path);
        let list = WorktreeChanges {
            id: tree.id.clone(),
            revision: tree.revision,
            cursor: None,
        };
        assert!(service
            .changes("alice", &list)
            .await
            .unwrap()
            .files
            .is_empty());
        assert_eq!(
            service.changes("bob", &list).await.unwrap_err(),
            WorktreeError::Forbidden
        );
        fs::write(root.join("file"), "committed\n").unwrap();
        git(root, &["mv", "old", "new name"]);
        git(root, &["commit", "-am", "first"]);
        fs::write(root.join("file"), "staged\n").unwrap();
        git(root, &["add", "file"]);
        fs::write(root.join("file"), "unstaged\n").unwrap();
        fs::remove_file(root.join("gone")).unwrap();
        let (untracked, displayed) = if cfg!(windows) {
            ("-new file", "-new file")
        } else {
            ("-new\nfile", "-new\\x0afile")
        };
        fs::write(root.join(untracked), "untracked\n").unwrap();
        fs::write(root.join("bin"), b"a\0b").unwrap();
        fs::write(root.join("large"), "large line\n".repeat(100_000)).unwrap();
        // APFS rejects non-UTF-8 names. Build a real tree without checking the name out.
        #[cfg(unix)]
        {
            use std::{io::Write, process::Stdio};
            fs::write(root.join(r"invalid\xff"), "literal name\n").unwrap();
            let mut entries = git(root, &["ls-tree", "HEAD"]).into_bytes();
            let blob = git(root, &["rev-parse", "HEAD:file"]);
            entries.extend(format!("\n100644 blob {blob}\tinvalid").as_bytes());
            entries.extend(b"\xff\n");
            let mut child = Command::new("git")
                .arg("mktree")
                .current_dir(root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(&entries).unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success());
            let snapshot = String::from_utf8(out.stdout).unwrap();
            let head = git(
                root,
                &["commit-tree", snapshot.trim(), "-p", "HEAD", "-m", "raw"],
            );
            git(root, &["update-ref", "HEAD", &head]);
        }
        let page = service.changes("alice", &list).await.unwrap();
        let files = page.files;
        let mut expected = vec![
            (Cumulative, "file", "M", "+unstaged"),
            (Committed, "file", "M", "+committed"),
            (Staged, "file", "M", "+staged"),
            (Unstaged, "file", "M", "+unstaged"),
            (Cumulative, "gone", "D", "-delete me"),
            (Unstaged, "gone", "D", "-delete me"),
            (Cumulative, "new name", "R", "rename from old"),
            (Committed, "new name", "R", "rename from old"),
        ];
        for scope in [Cumulative, Untracked] {
            expected.extend([
                (scope, displayed, "?", "+untracked"),
                (scope, "bin", "?", ""),
                (scope, "large", "?", "+large line"),
            ]);
        }
        #[cfg(unix)]
        expected.extend([
            (Cumulative, r"invalid\\xff", "?", "+literal name"),
            (Untracked, r"invalid\\xff", "?", "+literal name"),
            (Committed, "invalid\\xff", "A", "+committed"),
            (Staged, "invalid\\xff", "D", "-committed"),
        ]);
        assert_eq!(files.len(), expected.len());
        let request = |file: &aleph_protocol::worktrees::WorktreeFile| WorktreeDiff {
            id: tree.id.clone(),
            generation: page.generation.clone(),
            file_id: file.file_id.clone(),
            cursor: None,
        };
        for (scope, path, status, marker) in expected {
            let file = files
                .iter()
                .find(|f| f.scope == scope && f.path == path)
                .unwrap();
            assert_eq!(file.status, status);
            assert_eq!(file.old_path.as_deref(), (status == "R").then_some("old"));
            let mut input = request(file);
            let diff = service.diff("alice", &input).await.unwrap();
            assert_eq!(diff.generation, page.generation);
            assert_eq!(diff.binary, path == "bin");
            assert_eq!(diff.truncated, path == "large");
            assert!(diff.patch.contains(marker), "{path}: {}", diff.patch);
            if path == "large" {
                input.cursor = Some(diff.next_cursor.unwrap());
                assert!(service
                    .diff("alice", &input)
                    .await
                    .unwrap()
                    .patch
                    .contains(marker));
            }
        }
        let mut input = request(&files[0]);
        assert_eq!(
            service.diff("bob", &input).await.unwrap_err(),
            WorktreeError::Forbidden
        );
        input.file_id = "../file".into();
        assert_eq!(
            service.diff("alice", &input).await.unwrap_err(),
            WorktreeError::InvalidRequest
        );
        fs::write(root.join("file"), "external\n").unwrap();
        assert_eq!(
            service
                .diff("alice", &request(&files[0]))
                .await
                .unwrap_err(),
            WorktreeError::Conflict
        );
        assert_ne!(
            service.changes("alice", &list).await.unwrap().generation,
            page.generation
        );
    });
}

#[test]
fn worktree_changes_matrix_cursors_and_external_generation() {
    use aleph_protocol::worktrees::{Revision, WorktreeChanges, WorktreeDiff};
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let service = f.service();
        let a = service.create("alice", f.input("a")).await.unwrap();
        let b = service.create("alice", f.input("b")).await.unwrap();
        for tree in [&a, &b] {
            for n in 0..40 {
                fs::write(
                    Path::new(&tree.path).join(format!("untracked-{n}")),
                    "first",
                )
                .unwrap();
            }
        }
        let list = WorktreeChanges {
            id: a.id.clone(),
            revision: a.revision,
            cursor: None,
        };
        let first = service.changes("alice", &list).await.unwrap();
        let next = WorktreeChanges {
            cursor: first.next_cursor.clone(),
            ..list.clone()
        };
        let last = service.changes("alice", &next).await.unwrap();
        assert_eq!(first.generation, last.generation);
        assert!(next.cursor.is_some() && last.next_cursor.is_none());
        assert_eq!(
            first
                .files
                .iter()
                .chain(&last.files)
                .map(|f| &f.file_id)
                .collect::<HashSet<_>>()
                .len(),
            80
        );
        let b_page = service
            .changes(
                "alice",
                &WorktreeChanges {
                    id: b.id.clone(),
                    revision: b.revision,
                    cursor: None,
                },
            )
            .await
            .unwrap();
        let mut input = WorktreeDiff {
            id: b.id,
            generation: b_page.generation,
            file_id: first.files[0].file_id.clone(),
            cursor: None,
        };
        assert_eq!(
            service.diff("alice", &input).await.unwrap_err(),
            WorktreeError::InvalidRequest
        );
        input.id = a.id;
        input.generation = first.generation;
        assert!(service
            .diff("alice", &input)
            .await
            .unwrap()
            .patch
            .contains("first"));
        let root = Path::new(&a.path);
        fs::write(root.join(&first.files[0].path), "other").unwrap();
        assert_eq!(
            service.diff("alice", &input).await.unwrap_err(),
            WorktreeError::Conflict
        );
        assert_eq!(
            service.changes("alice", &next).await.unwrap_err(),
            WorktreeError::Conflict
        );
        let edited = service.changes("alice", &list).await.unwrap();
        let updated = service
            .changes(
                "alice",
                &WorktreeChanges {
                    cursor: edited.next_cursor.clone(),
                    ..list.clone()
                },
            )
            .await
            .unwrap();
        assert_eq!(last.files[0].selection_key, updated.files[0].selection_key);
        assert_ne!(last.files[0].file_id, updated.files[0].file_id);
        git(root, &["add", "untracked-1"]);
        let staged = service.changes("alice", &list).await.unwrap();
        assert_ne!(edited.generation, staged.generation);
        git(root, &["commit", "--allow-empty", "-m", "staged"]);
        let committed = service.changes("alice", &list).await.unwrap();
        assert_ne!(staged.generation, committed.generation);
        git(root, &["commit", "--allow-empty", "-m", "empty"]);
        assert_ne!(
            service.changes("alice", &list).await.unwrap().generation,
            committed.generation
        );
        assert_eq!(
            service
                .changes(
                    "alice",
                    &WorktreeChanges {
                        revision: Revision(a.revision.0 + 1),
                        ..list
                    }
                )
                .await
                .unwrap_err(),
            WorktreeError::Conflict
        );
    });
}

#[test]
fn worktree_changes_selection_distinguishes_rename_sources() {
    use aleph_protocol::worktrees::{ChangeScope::Cumulative, WorktreeChanges};
    run_test(async {
        let f = Fixture::new("");
        fs::write(f.root.join("other"), "second").unwrap();
        f.commit();
        let service = f.service();
        let tree = service
            .create("alice", f.input("rename-source"))
            .await
            .unwrap();
        let root = Path::new(&tree.path);
        let list = WorktreeChanges {
            id: tree.id,
            revision: tree.revision,
            cursor: None,
        };
        let mut keys = Vec::new();
        for source in ["file", "other"] {
            git(root, &["mv", source, "dest"]);
            let page = service.changes("alice", &list).await.unwrap();
            let row = page
                .files
                .iter()
                .find(|f| f.scope == Cumulative && f.path == "dest" && f.status == "R")
                .unwrap();
            assert_eq!(row.old_path.as_deref(), Some(source));
            keys.push(row.selection_key.clone());
            git(root, &["mv", "dest", source]);
        }
        assert_ne!(keys[0], keys[1]);
    });
}

#[test]
fn worktree_changes_selection_distinguishes_recreated_path() {
    use aleph_protocol::worktrees::{ChangeScope::Cumulative, WorktreeChanges, WorktreeDiff};
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let service = f.service();
        let tree = service.create("alice", f.input("recreate")).await.unwrap();
        let root = Path::new(&tree.path);
        git(root, &["rm", "file"]);
        git(root, &["commit", "-m", "delete"]);
        let list = WorktreeChanges {
            id: tree.id,
            revision: tree.revision,
            cursor: None,
        };
        let before = service.changes("alice", &list).await.unwrap();
        let deleted = before.files.iter().find(|f| f.scope == Cumulative).unwrap();
        assert_eq!(deleted.status, "D");
        fs::write(root.join("file"), "replacement").unwrap();
        let after = service.changes("alice", &list).await.unwrap();
        assert!(after
            .files
            .iter()
            .any(|f| f.scope == Cumulative && f.path == "file" && f.status == "?"));
        let mut matches = after
            .files
            .iter()
            .filter(|f| f.selection_key == deleted.selection_key);
        let restored = matches.next().unwrap();
        assert!(matches.next().is_none());
        assert_eq!(restored.status, "D");
        assert_ne!(restored.file_id, deleted.file_id);
        let patch = service
            .diff(
                "alice",
                &WorktreeDiff {
                    id: list.id,
                    generation: after.generation,
                    file_id: restored.file_id.clone(),
                    cursor: None,
                },
            )
            .await
            .unwrap();
        assert!(patch.patch.contains("-original"));
    });
}

#[test]
fn worktree_changes_matrix_file_directory_replacements() {
    use aleph_protocol::worktrees::{ChangeScope::*, WorktreeChanges, WorktreeDiff};
    run_test(async {
        let f = Fixture::new("");
        fs::create_dir(f.root.join("dir")).unwrap();
        fs::write(f.root.join("dir/child"), "old child\n").unwrap();
        fs::write(f.root.join("left"), "move parent\n").unwrap();
        fs::create_dir(f.root.join("right")).unwrap();
        fs::write(f.root.join("right/sub"), "move child\n").unwrap();
        let original: String = (1..=20).map(|i| format!("line {i:02}\n")).collect();
        fs::write(f.root.join("a"), &original).unwrap();
        fs::write(f.root.join("nested"), &original).unwrap();
        let reverse = original.replace("line", "back");
        fs::create_dir(f.root.join("reverse")).unwrap();
        fs::write(f.root.join("reverse/b"), &reverse).unwrap();
        fs::write(
            f.root.join("reverse/moved"),
            reverse.replace("back 10", "back XX"),
        )
        .unwrap();
        f.commit();
        let service = f.service();
        let tree = service.create("alice", f.input("swap")).await.unwrap();
        let root = Path::new(&tree.path);
        fs::remove_file(root.join("file")).unwrap();
        fs::create_dir(root.join("file")).unwrap();
        fs::write(root.join("file/child"), "new child\n").unwrap();
        fs::remove_file(root.join("dir/child")).unwrap();
        fs::remove_dir(root.join("dir")).unwrap();
        fs::write(root.join("dir"), "new parent\n").unwrap();
        fs::rename(root.join("left"), root.join("parent")).unwrap();
        fs::create_dir(root.join("left")).unwrap();
        fs::rename(root.join("right/sub"), root.join("left/sub")).unwrap();
        fs::remove_dir(root.join("right")).unwrap();
        fs::rename(root.join("parent"), root.join("right")).unwrap();
        fs::remove_file(root.join("nested")).unwrap();
        fs::create_dir(root.join("nested")).unwrap();
        // The exact match belongs to a, even when reading nested's patch alone.
        fs::rename(root.join("a"), root.join("nested/a")).unwrap();
        fs::write(
            root.join("nested/moved"),
            original.replace("line 10", "line XX"),
        )
        .unwrap();
        fs::write(root.join("nested/extra"), "sibling\n").unwrap();
        fs::rename(root.join("reverse/b"), root.join("b")).unwrap();
        fs::remove_file(root.join("reverse/moved")).unwrap();
        fs::remove_dir(root.join("reverse")).unwrap();
        fs::write(root.join("reverse"), reverse).unwrap();
        git(root, &["add", "-A"]);
        let list = WorktreeChanges {
            id: tree.id.clone(),
            revision: tree.revision,
            cursor: None,
        };
        let page = service.changes("alice", &list).await.unwrap();
        let expected = [
            ("file", None, "-original"),
            ("file/child", None, "+new child"),
            ("dir", None, "+new parent"),
            ("dir/child", None, "-old child"),
            ("right", Some("left"), "rename from left\n"),
            ("left/sub", Some("right/sub"), "rename from right/sub\n"),
            ("nested/a", Some("a"), "rename from a\n"),
            ("nested/moved", Some("nested"), "-line 10\n+line XX\n"),
            ("nested/extra", None, "+sibling"),
            ("b", Some("reverse/b"), "rename from reverse/b\n"),
            ("reverse", Some("reverse/moved"), "-back XX\n+back 10\n"),
        ];
        assert_eq!(page.files.len(), 2 * expected.len());
        for scope in [Cumulative, Staged] {
            for (path, old_path, marker) in expected {
                let file = page
                    .files
                    .iter()
                    .find(|f| f.scope == scope && f.path == path)
                    .unwrap();
                let request = WorktreeDiff {
                    id: tree.id.clone(),
                    generation: page.generation.clone(),
                    file_id: file.file_id.clone(),
                    cursor: None,
                };
                assert_eq!(file.old_path.as_deref(), old_path, "{scope:?} {path}");
                let patch = service.diff("alice", &request).await.unwrap().patch;
                assert!(patch.contains(marker), "{patch}");
                assert_eq!(patch.matches("diff --git ").count(), 1, "{patch}");
            }
        }
    });
}

#[test]
fn worktree_changes_matrix_order_file_after_cache_rebuild() {
    use aleph_protocol::worktrees::{WorktreeChanges, WorktreeDiff};
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let service = f.service();
        let tree = service.create("alice", f.input("order")).await.unwrap();
        let root = Path::new(&tree.path);
        fs::write(root.join("a"), "first\n").unwrap();
        fs::write(root.join("b"), "second\n").unwrap();
        git(root, &["add", "a", "b"]);
        let order = format!("{}/order", git(&f.root, &["rev-parse", "--show-toplevel"]));
        fs::write(&order, "a\nb\n").unwrap();
        git(root, &["config", "diff.orderFile", &order]);
        assert_eq!(git(root, &["diff", "--cached", "--name-only"]), "a\nb");
        let list = WorktreeChanges {
            id: tree.id.clone(),
            revision: tree.revision,
            cursor: None,
        };
        let page = service.changes("alice", &list).await.unwrap();
        let request = WorktreeDiff {
            id: tree.id.clone(),
            generation: page.generation.clone(),
            file_id: page.files[0].file_id.clone(),
            cursor: None,
        };
        assert_eq!(page.files[0].path, "a");
        fs::write(&order, "b\na\n").unwrap();
        assert_eq!(git(root, &["diff", "--cached", "--name-only"]), "b\na");
        let reopened = f.service();
        let patch = reopened.diff("alice", &request).await.unwrap().patch;
        assert!(patch.contains("+first"), "{patch}");
        assert_eq!(reopened.changes("alice", &list).await.unwrap(), page);
    });
}

#[test]
fn worktree_changes_matrix_untracked_dash() {
    use aleph_protocol::worktrees::{WorktreeChanges, WorktreeDiff};
    run_test(async {
        let f = Fixture::new("");
        f.commit();
        let service = f.service();
        let tree = service.create("alice", f.input("dash")).await.unwrap();
        fs::write(Path::new(&tree.path).join("-"), "dash content\n").unwrap();
        let list = WorktreeChanges {
            id: tree.id.clone(),
            revision: tree.revision,
            cursor: None,
        };
        let page = service.changes("alice", &list).await.unwrap();
        assert_eq!(page.files.len(), 2);
        for file in page.files {
            assert_eq!(file.path, "-");
            let request = WorktreeDiff {
                id: tree.id.clone(),
                generation: page.generation.clone(),
                file_id: file.file_id,
                cursor: None,
            };
            let patch = service.diff("alice", &request).await.unwrap().patch;
            assert!(patch.contains("+dash content"), "{patch}");
        }
    });
}

#[cfg(unix)]
#[test]
fn worktree_preview_ownership() {
    use aleph_protocol::worktrees::{CommandPort, PreviewCommand};
    use std::net::TcpListener;
    run_test(async {
        let fixture = Fixture::new("");
        fixture.commit();
        let service = fixture.service();
        let tree = service
            .create("alice", fixture.input("preview"))
            .await
            .unwrap();
        let root = service.task_directory("alice", &tree.id).await.unwrap().cwd;
        assert!(service.task_directory("mallory", &tree.id).await.is_err());
        let external = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = external.local_addr().unwrap().port();
        let mut command = PreviewCommand {
            executable: "python3".into(),
            argv: vec![
                "-m".into(),
                "http.server".into(),
                "0".into(),
                "--bind".into(),
                "127.0.0.1".into(),
            ],
            relative_cwd: ".".into(),
            port: CommandPort::Argument(2),
            readiness_path: "/".into(),
        };
        for (mode, attempts) in [
            (CommandPort::Argument(2), 3),
            (CommandPort::Env("PORT".into()), 3),
            (CommandPort::Fixed(port), 1),
        ] {
            command.port = mode;
            let result = preview::launch(&root, &command, || Ok(port))
                .await
                .unwrap_err();
            assert_eq!(result.attempts, attempts);
            assert_eq!(result.reason, "port_conflict");
        }
        assert!(std::net::TcpStream::connect(external.local_addr().unwrap()).is_ok());
        command.port = CommandPort::Argument(2);
        fs::write(root.join("index.html"), "preview ownership").unwrap();
        let (mut process, _origin) = preview::launch(&root, &command, preview::free_port)
            .await
            .unwrap();
        assert_eq!(process.attempts, 1);
        assert!(process.owns_listener().await);
        assert!(process.stop().await);
        assert!(!process.owns_listener().await);
        assert!(std::net::TcpStream::connect(external.local_addr().unwrap()).is_ok());
        // A dev server may hold the socket in a worker, not the leader.
        command.port = CommandPort::Env("PORT".into());
        command.argv = vec![
            "-c".into(),
            "import os,subprocess,sys; subprocess.run([sys.executable,'-m','http.server',os.environ['PORT'],'--bind','127.0.0.1'])".into(),
        ];
        let (mut worker, _origin) = preview::launch(&root, &command, preview::free_port)
            .await
            .unwrap();
        assert!(worker.owns_listener().await);
        assert!(worker.stop().await);
        assert!(std::net::TcpStream::connect(("127.0.0.1", worker.port)).is_err());
        command.executable = "false".into();
        assert_eq!(
            preview::launch(&root, &command, preview::free_port)
                .await
                .unwrap_err()
                .attempts,
            1
        );
        command.relative_cwd = "../".into();
        assert!(preview::directory(&root, &command).is_err());
        std::os::unix::fs::symlink(&fixture.root, root.join("escape")).unwrap();
        command.relative_cwd = "escape".into();
        assert!(preview::directory(&root, &command).is_err());
    });
}

#[cfg(unix)]
#[test]
fn worktree_preview_ownership_rejects_host_mismatch() {
    run_test(reject_mismatched_host());
}

#[cfg(unix)]
async fn reject_mismatched_host() {
    use aleph_protocol::worktrees::{CommandPort, PreviewCommand};
    let root = tempfile::tempdir().unwrap();
    let port = preview::free_port().unwrap();
    let command = PreviewCommand {
        executable: "python3".into(),
        argv: vec![
            "-c".into(),
            r#"import http.server, sys
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        matches = self.headers['Host'] == '127.0.0.1:' + sys.argv[1]
        if not matches: open('rejected-host', 'w').close()
        self.send_response(200 if matches else 403)
        self.end_headers()
http.server.HTTPServer(('127.0.0.1', int(sys.argv[1])), Handler).serve_forever()"#
                .into(),
            port.to_string(),
        ],
        relative_cwd: ".".into(),
        port: CommandPort::Fixed(port),
        readiness_path: "/".into(),
    };
    let failure = preview::launch(
        &root.path().canonicalize().unwrap(),
        &command,
        preview::free_port,
    )
    .await
    .unwrap_err();
    assert_eq!(failure.reason, "readiness_unconfirmed");
    assert!(root.path().join("rejected-host").exists());
    assert_eq!(failure.attempts, 1);
}

#[cfg(unix)]
#[test]
fn worktree_preview_ownership_approval_receipts_and_disabled_browser() {
    use crate::{
        capability::browser_source::BrowserCapabilitySource,
        exec::{ApprovalDecisionType, ExecApprovalManager},
        gateway::{
            browser_provider::{BrowserProviderDesired, BrowserProviderRuntime},
            security::store::{SecurityStore, UserRole},
        },
    };
    use aleph_protocol::{
        browser_workspace::WorkspaceRequest,
        worktrees::{CommandPort, PreviewCommand, PreviewViewer, StartPreview, StopPreview},
    };
    run_test(async {
        let fixture = Fixture::new("");
        fixture.commit();
        let service = fixture.service();
        let tree = service
            .create("alice", fixture.input("preview"))
            .await
            .unwrap();
        let users = Arc::new(SecurityStore::in_memory().unwrap());
        users
            .create_user("alice", "Alice", UserRole::Member)
            .unwrap();
        let approvals = Arc::new(ExecApprovalManager::new());
        let mut config = crate::config::Config::default();
        config.policies.browser.enabled = false;
        let runtime = BrowserProviderRuntime::new(
            fixture.root.join("server"),
            fixture.root.join("browser"),
            BrowserProviderDesired::from_config(&config),
        );
        use crate::gateway::{
            session_manager::{SessionManager, SessionManagerConfig, SessionState},
            session_store::SessionStore,
        };
        let db_path = fixture.root.join("preview-sessions.db");
        let sessions: Arc<dyn SessionStore> = Arc::new(
            SessionManager::new(SessionManagerConfig {
                db_path: db_path.clone(),
                ..Default::default()
            })
            .unwrap(),
        );
        let manager = preview::Previews::new(
            service.store.clone(),
            users,
            Arc::new(BrowserCapabilitySource::new(runtime)),
            approvals.clone(),
            Arc::new(tokio::sync::RwLock::new(config)),
            sessions.clone(),
        );
        let mut input = StartPreview {
            id: tree.id.clone(),
            operation_id: OperationId("denied".into()),
            command: PreviewCommand {
                executable: "python3".into(),
                argv: vec![
                    "-m".into(),
                    "http.server".into(),
                    "0".into(),
                    "--bind".into(),
                    "127.0.0.1".into(),
                ],
                relative_cwd: ".".into(),
                port: CommandPort::Argument(2),
                readiness_path: "/".into(),
            },
        };
        let start = |input| manager.start(&service, "alice", input);
        // A temporary metadata failure must not consume the operation key.
        let db = rusqlite::Connection::open(db_path).unwrap();
        db.execute_batch("ALTER TABLE sessions RENAME TO temporarily_missing")
            .unwrap();
        assert_eq!(
            start(input.clone()).await.unwrap_err(),
            WorktreeError::Storage
        );
        db.execute_batch("ALTER TABLE temporarily_missing RENAME TO sessions")
            .unwrap();
        let pending = start(input.clone()).await.unwrap();
        let card = approvals
            .get_pending(pending["approval_id"].as_str().unwrap())
            .unwrap()
            .record;
        let key = crate::gateway::router::SessionKey::from_key_string(&card.session_key).unwrap();
        let meta = sessions
            .get_metadata(&key)
            .await
            .unwrap()
            .expect("fresh approval session");
        assert_eq!(meta.owner_user_id.as_deref(), Some("alice"));
        assert_eq!(meta.scope_id.as_deref(), Some("personal:alice"));
        assert_eq!(pending["state"], "approval_required");
        assert_eq!(start(input.clone()).await.unwrap(), pending);
        let mut changed = input.clone();
        changed.command.executable = "false".into();
        assert_eq!(start(changed).await.unwrap_err(), WorktreeError::Conflict);
        assert!(approvals.resolve(
            pending["approval_id"].as_str().unwrap(),
            ApprovalDecisionType::Deny,
            None
        ));
        tokio::task::yield_now().await;
        assert_eq!(start(input.clone()).await.unwrap()["state"], "denied");
        assert_eq!(
            manager.list("alice", &tree.id).await.unwrap(),
            serde_json::json!([])
        );
        sessions.close_session(&key, None).await.unwrap();
        input.operation_id = OperationId("stopped-session".into());
        let stopped = start(input.clone()).await.unwrap();
        assert_eq!(stopped["state"], "approval_required");
        assert_eq!(
            sessions.get_state(&key).await.unwrap(),
            SessionState::Stopped
        );
        assert!(approvals.resolve(
            stopped["approval_id"].as_str().unwrap(),
            ApprovalDecisionType::Deny,
            None
        ));
        let second = service
            .create_session("alice", &tree.id, &OperationId("another-session".into()))
            .await
            .unwrap();
        let other = crate::gateway::router::SessionKey::from_key_string(&second.0).unwrap();
        crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal("alice")),
            sessions.get_or_create(&other),
        )
        .await
        .unwrap();
        sessions
            .set_state(&other, SessionState::Idle)
            .await
            .unwrap();
        input.operation_id = OperationId("approved".into());
        let pending = start(input.clone()).await.unwrap();
        assert_eq!(
            approvals
                .get_pending(pending["approval_id"].as_str().unwrap())
                .unwrap()
                .record
                .session_key,
            second.0
        );
        assert_eq!(
            sessions.get_state(&other).await.unwrap(),
            SessionState::Idle
        );
        assert_eq!(
            sessions.get_state(&key).await.unwrap(),
            SessionState::Stopped
        );
        assert!(approvals.resolve(
            pending["approval_id"].as_str().unwrap(),
            ApprovalDecisionType::AllowOnce,
            None
        ));
        tokio::task::yield_now().await;
        let ready = start(input.clone()).await.unwrap();
        assert_eq!(ready["state"], "ready", "{ready}");
        assert!(ready["tab"].is_null() && ready["warning"].as_str().unwrap().contains("isolation"));
        assert_eq!(start(input.clone()).await.unwrap(), ready);
        // A warning about browser isolation must leave a usable service URL.
        let url = ready["url"].as_str().unwrap();
        let address = url.strip_prefix("http://").unwrap().trim_end_matches('/');
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
            let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
            stream
                .write_all(
                    format!("GET / HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n")
                        .as_bytes(),
                )
                .await
                .unwrap();
            let mut status = String::new();
            BufReader::new(stream).read_line(&mut status).await.unwrap();
            assert_eq!(status.split_whitespace().nth(1), Some("200"));
        })
        .await
        .unwrap();
        manager
            .assert_revoked_during_verification(&tree, ready["process_id"].as_str().unwrap())
            .await;
        assert_eq!(
            manager
                .viewer(
                    "alice",
                    PreviewViewer {
                        id: tree.id.clone(),
                        operation: WorkspaceRequest::List
                    }
                )
                .await
                .unwrap_err(),
            WorktreeError::IsolationUnavailable
        );
        let stop = StopPreview {
            id: tree.id.clone(),
            operation_id: OperationId("stop".into()),
            process_id: ready["process_id"].as_str().unwrap().into(),
        };
        assert!(manager.stop("mallory", stop.clone()).await.is_err());
        assert_eq!(
            manager.stop("alice", stop.clone()).await.unwrap()["stopped"],
            true
        );
        assert_eq!(manager.stop("alice", stop).await.unwrap()["stopped"], true);
        assert_eq!(start(input.clone()).await.unwrap()["state"], "exited");

        input.operation_id = OperationId("lifecycle-stop".into());
        let pending = start(input.clone()).await.unwrap();
        assert!(approvals.resolve(
            pending["approval_id"].as_str().unwrap(),
            ApprovalDecisionType::AllowOnce,
            None
        ));
        tokio::task::yield_now().await;
        let launched = start(input.clone()).await.unwrap();
        let bound = launched["port"].as_u64().unwrap() as u16;
        assert!(manager.stop_worktree(&tree).await);
        assert!(std::net::TcpStream::connect(("127.0.0.1", bound)).is_err());
        assert_eq!(start(input.clone()).await.unwrap()["state"], "exited");

        input.operation_id = OperationId("race-stop".into());
        let pending = start(input.clone()).await.unwrap();
        assert!(approvals.resolve(
            pending["approval_id"].as_str().unwrap(),
            ApprovalDecisionType::AllowOnce,
            None
        ));
        tokio::task::yield_now().await;
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        manager.pause_before_recheck(barrier.clone()).await;
        let race = async {
            let (result, ()) = tokio::join!(start(input.clone()), async {
                barrier.wait().await;
                let _lease = super::git::lock(
                    Path::new(&tree.repository).join(format!("aleph-{}.lock", tree.id.0)),
                )
                .await
                .unwrap();
                barrier.wait().await;
                assert!(manager.stop_worktree(&tree).await);
            });
            assert!(result.is_err());
        };
        tokio::time::timeout(std::time::Duration::from_secs(4), race)
            .await
            .unwrap();

        // The group leader outlives a worker that voluntarily releases its socket.
        let root = service.task_directory("alice", &tree.id).await.unwrap().cwd;
        input.operation_id = OperationId("takeover".into());
        input.command.port = CommandPort::Env("PORT".into());
        input.command.argv = vec!["-c".into(), r#"import os, subprocess, sys, time
worker = subprocess.Popen([sys.executable, '-m', 'http.server', os.environ['PORT'], '--bind', '127.0.0.1'])
while not os.path.exists('release'): time.sleep(.01)
worker.terminate()
worker.wait()
open('released', 'w').close()
time.sleep(30)"#.into()];
        let pending = start(input.clone()).await.unwrap();
        assert!(approvals.resolve(
            pending["approval_id"].as_str().unwrap(),
            ApprovalDecisionType::AllowOnce,
            None
        ));
        tokio::task::yield_now().await;
        let ready = start(input.clone()).await.unwrap();
        assert_eq!(ready["state"], "ready", "{ready}");
        let url = ready["url"].as_str().unwrap();
        let proxy = url.strip_prefix("http://").unwrap().trim_end_matches('/');
        assert_ne!(proxy, format!("127.0.0.1:{}", ready["port"]));
        fs::write(root.join("release"), "").unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while !root.join("released").exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let port = ready["port"].as_u64().unwrap() as u16;
        let replacement = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        assert_eq!(
            manager.list("alice", &tree.id).await.unwrap(),
            serde_json::json!([])
        );
        assert_eq!(start(input).await.unwrap()["state"], "exited");
        assert!(std::net::TcpStream::connect(replacement.local_addr().unwrap()).is_ok());
    });
}

mod lifecycle_guards {
    use super::*;
    use crate::gateway::security::store::{SecurityStore, UserRole};
    use aleph_protocol::worktrees::{LifecycleAction::*, LifecycleRequest};

    struct Stop(bool);
    impl lifecycle::LifecycleResources for Stop {
        async fn stop(&self, _: &WorktreeSnapshot) -> Result<(), WorktreeError> {
            self.0.then_some(()).ok_or(WorktreeError::Conflict)
        }
    }

    fn users() -> SecurityStore {
        let users = SecurityStore::in_memory().unwrap();
        for id in ["alice", "bob"] {
            users.create_user(id, id, UserRole::Member).unwrap();
        }
        users
    }

    fn request(tree: &WorktreeSnapshot, op: &str) -> LifecycleRequest {
        LifecycleRequest {
            id: tree.id.clone(),
            revision: tree.revision,
            operation_id: OperationId(op.into()),
        }
    }

    fn commit_change(root: &Path, contents: &str) {
        fs::write(root.join("file"), contents).unwrap();
        git(root, &["commit", "-am", contents]);
    }

    #[test]
    fn worktree_startup_skips_held_lease_and_rechecks_five_trees() {
        run_test(async {
            let f = Fixture::new("");
            f.commit();
            let users = users();
            let service = f.service();
            let mut trees = Vec::new();
            for i in 0..5 {
                trees.push(
                    service
                        .create("alice", f.input(&format!("tree{i}")))
                        .await
                        .unwrap(),
                );
            }
            let lease = service
                .lifecycle_lease(&trees[0].id)
                .await
                .unwrap()
                .unwrap();
            git(Path::new(&trees[4].path), &["switch", "-c", "external"]);
            tokio::time::timeout(
                std::time::Duration::from_secs(12),
                f.service().reconcile_startup(&users),
            )
            .await
            .unwrap()
            .unwrap();
            let frozen = service.store.worktree(&trees[0].id).unwrap();
            assert_eq!(frozen.state, WorktreeState::NeedsAttention);
            assert!(frozen.diagnostic.unwrap().contains("timed out"));
            assert_eq!(
                service.store.worktree(&trees[4].id).unwrap().state,
                WorktreeState::NeedsAttention
            );
            drop(lease);
            f.service().reconcile_startup(&users).await.unwrap();
            for tree in &trees[..4] {
                assert_eq!(
                    service.store.worktree(&tree.id).unwrap().state,
                    WorktreeState::Ready
                );
            }
        });
    }

    #[test]
    fn worktree_merge_review_bounds_large_and_legacy_stats() {
        run_test(async {
            let f = Fixture::new("");
            f.commit();
            let users = users();
            let service = f.service();
            let life = service.lifecycle(&users, &Stop(true));
            let tree = service.create("alice", f.input("big")).await.unwrap();
            let path = Path::new(&tree.path);
            for i in 0..1100 {
                fs::write(path.join(format!("{}-{i}", "file".repeat(17))), "new").unwrap();
            }
            git(path, &["add", "."]);
            git(path, &["commit", "-m", "many changes"]);
            let proposal = request(&tree, "propose");
            let review = life.review("alice", Merge, &proposal).await.unwrap();
            assert!(review.changes.contains("[truncated]") && review.changes.contains("1100"));
            assert!(review.changes.len() <= 16384);
            let mut legacy = review.clone();
            legacy.changes = format!("{}\n 1100 files changed", "文".repeat(24000));
            Connection::open(&f.db)
                .unwrap()
                .execute(
                    "UPDATE worktree_lifecycle SET result=?1 WHERE ticket=?2",
                    rusqlite::params![serde_json::to_string(&legacy).unwrap(), legacy.ticket],
                )
                .unwrap();
            let small = service.create("alice", f.input("small")).await.unwrap();
            commit_change(Path::new(&small.path), "regular");
            let second = life
                .review("alice", Merge, &request(&small, "ordinary"))
                .await
                .unwrap();
            let page = life.reviews("alice", &f.project).unwrap();
            assert_eq!(page.pending.len(), 2);
            assert_eq!(page.pending[1], second);
            assert_eq!(
                page.pending[0],
                life.review("alice", Merge, &proposal).await.unwrap()
            );
            assert!(page.pending[0].changes.ends_with("1100 files changed"));
            assert!(page.pending[0].changes.len() <= 16384);
        });
    }

    #[test]
    fn worktree_lifecycle_guards_merge_and_history() {
        run_test(async {
            let f = Fixture::new("");
            f.commit();
            let users = users();
            let service = f.service();
            service.store.add_member(&f.project.0, "bob").unwrap();
            let tree = service.create("bob", f.input("create")).await.unwrap();
            let path = Path::new(&tree.path);
            commit_change(path, "first");
            let life = service.lifecycle(&users, &Stop(true));
            let review = life
                .review("bob", Merge, &request(&tree, "propose"))
                .await
                .unwrap();
            assert_eq!(
                life.review("bob", Merge, &request(&tree, "propose"))
                    .await
                    .unwrap(),
                review
            );
            assert_eq!(
                life.apply("bob", Merge, &request(&tree, "self"), Some(&review.ticket))
                    .await,
                Err(WorktreeError::Forbidden)
            );
            let confirm = request(&tree, "accept");
            let result = life
                .apply("alice", Merge, &confirm, Some(&review.ticket))
                .await
                .unwrap();
            assert_eq!(result.state, WorktreeState::Ready);
            assert_eq!(git(&f.root, &["rev-parse", "HEAD"]), review.source_commit);
            assert!(path.exists());
            assert_eq!(
                life.apply("alice", Merge, &confirm, Some(&review.ticket))
                    .await
                    .unwrap(),
                result
            );
            let tree = service.store.worktree(&tree.id).unwrap();
            assert!(life
                .apply("alice", Archive, &request(&tree, "other"), None)
                .await
                .is_err());
            life.apply("bob", Archive, &request(&tree, "archive"), None)
                .await
                .unwrap();
            let archived = service.store.worktree(&tree.id).unwrap();
            assert_eq!(archived.state, WorktreeState::Archived);
            assert!(path.exists());
            life.apply("bob", Restore, &request(&archived, "restore"), None)
                .await
                .unwrap();
            let restored = service.store.worktree(&tree.id).unwrap();
            assert_eq!(restored.state, WorktreeState::Ready);
            assert_eq!(restored.resources, tree.resources);
            service.store.remove_member(&f.project.0, "bob").unwrap();
            life.apply("alice", Archive, &request(&restored, "departed"), None)
                .await
                .unwrap();
            let archived = service.store.worktree(&tree.id).unwrap();
            let removal = life
                .review("alice", Remove, &request(&archived, "cleanup"))
                .await
                .unwrap();
            let confirm = request(&archived, "remove");
            let removed = life
                .apply("alice", Remove, &confirm, Some(&removal.ticket))
                .await
                .unwrap();
            assert_eq!(removed.state, WorktreeState::Removed);
            assert!(!path.exists());
            assert_eq!(
                git(&f.root, &["rev-parse", &tree.branch]),
                review.source_commit
            );
            assert_eq!(
                service.store.worktree(&tree.id).unwrap().resources,
                tree.resources
            );
            let restart = f.service();
            assert_eq!(
                restart
                    .lifecycle(&users, &Stop(true))
                    .apply("alice", Remove, &confirm, Some(&removal.ticket))
                    .await
                    .unwrap(),
                removed
            );
            assert!(life
                .apply(
                    "alice",
                    Remove,
                    &request(&archived, "again"),
                    Some(&removal.ticket)
                )
                .await
                .is_err());
        });
    }

    #[test]
    fn worktree_lifecycle_guards_unsafe_confirmations_preserve_files_and_head() {
        run_test(async {
            let users = users();
            for case in [
                "diverged",
                "target_advanced",
                "source_dirty",
                "switched",
                "stale",
                "ignored",
                "replaced",
                "stop",
                "dirty",
                "revoked",
                "untracked",
            ] {
                let f = Fixture::new("");
                f.commit();
                let service = f.service();
                service.store.add_member(&f.project.0, "bob").unwrap();
                let mut tree = service.create("bob", f.input("create")).await.unwrap();
                let path = PathBuf::from(&tree.path);
                commit_change(&path, "source");
                let stop = Stop(case != "stop");
                let life = service.lifecycle(&users, &stop);
                let action = if matches!(case, "ignored" | "replaced" | "untracked") {
                    life.apply("bob", Archive, &request(&tree, "archive"), None)
                        .await
                        .unwrap();
                    tree = service.store.worktree(&tree.id).unwrap();
                    Remove
                } else {
                    Merge
                };
                if case == "diverged" {
                    commit_change(&f.root, "other history");
                }
                let ticket = life
                    .review("bob", action, &request(&tree, "review"))
                    .await
                    .unwrap();
                match case {
                    "target_advanced" => commit_change(&f.root, "target"),
                    "source_dirty" => fs::write(path.join("file"), "uncommitted").unwrap(),
                    "switched" => {
                        git(&f.root, &["switch", "-c", "other"]);
                    }
                    "stale" => commit_change(&path, "next"),
                    "ignored" => {
                        fs::write(
                            Path::new(&tree.repository).join("info/exclude"),
                            "/.worktrees/\nsecret\n",
                        )
                        .unwrap();
                        fs::write(path.join("secret"), "only copy").unwrap();
                    }
                    "replaced" => {
                        fs::rename(&path, path.with_extension("old")).unwrap();
                        fs::create_dir(&path).unwrap();
                    }
                    "dirty" => fs::write(f.root.join("file"), "uncommitted").unwrap(),
                    "untracked" => fs::write(path.join("new"), "untracked").unwrap(),
                    "revoked" => {
                        service.store.remove_member(&f.project.0, "bob").unwrap();
                    }
                    _ => {}
                }
                let head_before = git(&f.root, &["rev-parse", "HEAD"]);
                assert!(
                    life.apply(
                        "alice",
                        action,
                        &request(&tree, "confirm"),
                        Some(&ticket.ticket)
                    )
                    .await
                    .is_err(),
                    "{case}"
                );
                let head_after = git(&f.root, &["rev-parse", "HEAD"]);
                assert_eq!(head_before, head_after, "{case}");
                assert!(path.exists(), "{case}");
                if case == "diverged" {
                    assert!(service
                        .store
                        .worktree(&tree.id)
                        .unwrap()
                        .diagnostic
                        .unwrap()
                        .contains("diverged"));
                }
                if case == "stop" {
                    let failed = service.store.worktree(&tree.id).unwrap();
                    assert_eq!(failed.state, WorktreeState::NeedsAttention);
                    assert!(failed.diagnostic.is_some());
                }
            }
        });
    }
    #[test]
    fn worktree_lifecycle_guards_no_implicit_target_or_reusable_ticket() {
        run_test(async {
            let f = Fixture::new("");
            f.commit();
            let users = users();
            let service = f.service();
            let lifecycle = service.lifecycle(&users, &Stop(true));
            let mut input = f.input("commit-base");
            input.base_ref = Some(git(&f.root, &["rev-parse", "HEAD"]));
            let pinned = service.create("alice", input.clone()).await.unwrap();
            assert!(lifecycle
                .review("alice", Merge, &request(&pinned, "propose"))
                .await
                .is_err());
            input.operation_id = OperationId("with-target".into());
            input.merge_target = Some("main".into());
            let tree = service.create("alice", input).await.unwrap();
            let path = Path::new(&tree.path);
            commit_change(path, "proposed");
            let head_before = git(&f.root, &["rev-parse", "HEAD"]);
            let proposal = lifecycle
                .review("alice", Merge, &request(&tree, "propose"))
                .await
                .unwrap();
            let confirm = request(&tree, "confirm");
            assert!(lifecycle
                .apply(
                    "alice",
                    Merge,
                    &request(&pinned, "wrong-tree"),
                    Some(&proposal.ticket)
                )
                .await
                .is_err());
            assert!(lifecycle
                .apply("alice", Merge, &confirm, None)
                .await
                .is_err());
            service
                .create_session("alice", &tree.id, &OperationId("new-session".into()))
                .await
                .unwrap();
            let latest = service.store.worktree(&tree.id).unwrap();
            assert_ne!(latest.revision, tree.revision);
            assert!(lifecycle
                .apply("alice", Merge, &confirm, Some(&proposal.ticket))
                .await
                .is_err());
            assert!(lifecycle
                .apply(
                    "alice",
                    Merge,
                    &request(&latest, "wrong-version"),
                    Some(&proposal.ticket)
                )
                .await
                .is_err());
            let head_after = git(&f.root, &["rev-parse", "HEAD"]);
            assert_eq!(head_before, head_after);
            assert!(path.exists());
        });
    }

    #[test]
    fn worktree_lifecycle_guards_recovery_after_interrupted_removal() {
        use crate::projects::store::worktrees::LifecycleOperation;
        run_test(async {
            let f = Fixture::new("");
            f.commit();
            let users = users();
            let service = f.service();
            let life = service.lifecycle(&users, &Stop(true));
            let created = service.create("alice", f.input("create")).await.unwrap();
            life.apply("alice", Archive, &request(&created, "archive"), None)
                .await
                .unwrap();
            let tree = service.store.worktree(&created.id).unwrap();
            let proposal = life
                .review("alice", Remove, &request(&tree, "review"))
                .await
                .unwrap();
            let confirm = request(&tree, "confirm");
            let op = LifecycleOperation {
                actor: "alice",
                action: Remove,
                request: &confirm,
                ticket: Some(&proposal.ticket),
            };
            let frozen = service.store.begin_lifecycle(&tree, &op, None).unwrap();
            service.store.enter_lifecycle_commit(&frozen, &op).unwrap();
            git(&f.root, &["worktree", "remove", "--", &tree.path]);
            let restart = f.service();
            restart.reconcile_startup(&users).await.unwrap();
            let removed = restart.store.worktree(&tree.id).unwrap();
            assert_eq!(removed.state, WorktreeState::Removed);
            let replay = restart
                .lifecycle(&users, &Stop(true))
                .apply("alice", Remove, &confirm, Some(&proposal.ticket))
                .await
                .unwrap();
            assert_eq!(replay.revision, removed.revision);
            assert_eq!(removed.resources, created.resources);
        });
    }

    #[test]
    fn worktree_lifecycle_guards_departed_cleanup_retry_and_hidden_modification() {
        run_test(async {
            let f = Fixture::new("");
            f.commit();
            let users = users();
            let service = f.service();
            service.store.add_member(&f.project.0, "bob").unwrap();
            let tree = service.create("bob", f.input("create")).await.unwrap();
            let life = service.lifecycle(&users, &Stop(true));
            assert!(life.reconcile_departed("alice", &tree.id).await.is_err());
            assert!(life.reviews("bob", &tree.project_id).is_err());
            service.store.remove_member(&f.project.0, "bob").unwrap();
            life.apply("alice", Archive, &request(&tree, "archive"), None)
                .await
                .unwrap();
            let archived = service.store.worktree(&tree.id).unwrap();
            let ticket = life
                .review("alice", Remove, &request(&archived, "review"))
                .await
                .unwrap();
            assert_eq!(
                life.reviews("alice", &tree.project_id).unwrap().pending,
                vec![ticket.clone()]
            );
            let path = Path::new(&tree.path);
            git(path, &["update-index", "--assume-unchanged", "file"]);
            fs::write(path.join("file"), "only copy").unwrap();
            assert!(life
                .apply(
                    "alice",
                    Remove,
                    &request(&archived, "remove"),
                    Some(&ticket.ticket)
                )
                .await
                .is_err());
            assert_eq!(fs::read_to_string(path.join("file")).unwrap(), "only copy");
            git(path, &["update-index", "--no-assume-unchanged", "file"]);
            commit_change(path, "preserved");
            let recovered = life.reconcile_departed("alice", &tree.id).await.unwrap();
            assert_eq!(recovered.state, WorktreeState::Archived);
            let archived = service.store.worktree(&tree.id).unwrap();
            let retry = life
                .review("alice", Remove, &request(&archived, "retry"))
                .await
                .unwrap();
            life.apply(
                "alice",
                Remove,
                &request(&archived, "confirm"),
                Some(&retry.ticket),
            )
            .await
            .unwrap();
            assert!(!path.exists());
        });
    }

    #[test]
    fn worktree_lifecycle_guards_merge_protects_sibling_and_ancestors() {
        run_test(async {
            for collision in ["descendant", "ancestor", "case-alias", "unicode-alias"] {
                let f = Fixture::new("");
                f.commit();
                let users = users();
                let service = f.service();
                let a = service.create("alice", f.input("a")).await.unwrap();
                let mut input = f.input("b");
                input.title = "Café".into();
                let b = service.create("alice", input).await.unwrap();
                let path = Path::new(&a.path);
                let sibling = Path::new(&b.path);
                let relative = sibling.strip_prefix(&f.root).unwrap();
                let target = match collision {
                    "ancestor" => path.join(relative.parent().unwrap()),
                    "unicode-alias" => {
                        git(path, &["config", "core.precomposeunicode", "false"]);
                        path.join(relative.to_str().unwrap().replace('é', "e\u{301}"))
                            .join("new-file")
                    }
                    "case-alias" => path
                        .join(relative.to_str().unwrap().to_uppercase())
                        .join("new-file"),
                    _ => path.join(relative).join("new-file"),
                };
                fs::create_dir_all(target.parent().unwrap()).unwrap();
                fs::write(&target, "unexpected").unwrap();
                git(path, &["add", "-f", "--", target.to_str().unwrap()]);
                git(path, &["commit", "-m", "collision"]);
                let files = || {
                    fs::read_dir(sibling)
                        .unwrap()
                        .map(|e| {
                            let e = e.unwrap();
                            (e.file_name(), fs::read(e.path()).unwrap())
                        })
                        .collect::<std::collections::BTreeMap<_, _>>()
                };
                let before = files();
                let life = service.lifecycle(&users, &Stop(true));
                let ticket = life
                    .review("alice", Merge, &request(&a, "review"))
                    .await
                    .unwrap();
                assert!(life
                    .apply(
                        "alice",
                        Merge,
                        &request(&a, "confirm"),
                        Some(&ticket.ticket)
                    )
                    .await
                    .is_err());
                assert_eq!(git(&f.root, &["rev-parse", "HEAD"]), ticket.target_commit);
                assert_eq!(files(), before);
                assert!(path.exists());
            }
        });
    }
    fn configure_ignore(path: &Path, name: &str) {
        let common = git(
            path,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        );
        let file = format!("{common}/test-ignore");
        fs::write(&file, format!("{name}\n")).unwrap();
        git(path, &["config", "core.excludesFile", &file]);
        let rule = git(path, &["check-ignore", "-v", "--", name]);
        let (source, matched) = rule.rsplit_once(":1:").unwrap();
        assert!(
            source.trim_end_matches('"').ends_with("/test-ignore"),
            "{rule}"
        );
        assert_eq!(matched, format!("{name}\t{name}"));
    }

    async fn apply_during_scan<T: std::fmt::Debug>(
        barrier: &tokio::sync::Barrier,
        apply: impl std::future::Future<Output = T>,
        change: impl FnOnce(),
    ) -> T {
        tokio::pin!(apply);
        tokio::select! {
            result = &mut apply => panic!("apply returned before scan: {result:?}"),
            _ = barrier.wait() => {}
        }
        change();
        // Once released, apply may finish before the second wait is polled again.
        let (result, _) = tokio::join!(apply, barrier.wait());
        result
    }

    struct ScanPause(tokio::sync::Barrier);
    impl lifecycle::LifecycleResources for ScanPause {
        async fn stop(&self, _: &WorktreeSnapshot) -> Result<(), WorktreeError> {
            Ok(())
        }
        async fn scanned(&self) {
            self.0.wait().await;
            self.0.wait().await;
        }
    }

    #[test]
    fn worktree_lifecycle_guards_ignored_file_after_scan() {
        run_test(async {
            let f = Fixture::new("");
            f.commit();
            let users = users();
            let service = f.service();
            let tree = service.create("alice", f.input("create")).await.unwrap();
            let pause = ScanPause(tokio::sync::Barrier::new(2));
            let life = service.lifecycle(&users, &pause);
            life.apply("alice", Archive, &request(&tree, "archive"), None)
                .await
                .unwrap();
            let tree = service.store.worktree(&tree.id).unwrap();
            let path = Path::new(&tree.path);
            let ignored = path.join("only-copy");
            configure_ignore(path, "only-copy");
            let ticket = life
                .review("alice", Remove, &request(&tree, "proposal"))
                .await
                .unwrap();
            let confirm = request(&tree, "confirm");
            let result = apply_during_scan(
                &pause.0,
                life.apply("alice", Remove, &confirm, Some(&ticket.ticket)),
                || {
                    fs::write(&ignored, "unique").unwrap();
                },
            )
            .await;
            assert_eq!(result, Err(WorktreeError::Conflict));
            assert!(path.is_dir());
            assert_eq!(fs::read(&ignored).unwrap(), b"unique");
            assert_eq!(git(&f.root, &["rev-parse", "HEAD"]), ticket.target_commit);
        });
    }

    #[test]
    fn worktree_lifecycle_guards_revocation_at_final_removal_scan() {
        struct FinalScanPause(tokio::sync::Barrier);
        impl lifecycle::LifecycleResources for FinalScanPause {
            async fn stop(&self, _: &WorktreeSnapshot) -> Result<(), WorktreeError> {
                Ok(())
            }
            async fn removal_scanned(&self) {
                self.0.wait().await;
                self.0.wait().await;
            }
        }
        run_test(async {
            for revoked in ["bob", "alice"] {
                let f = Fixture::new("");
                f.commit();
                let users = users();
                let service = f.service();
                let peer = f.service();
                service.store.add_member(&f.project.0, "bob").unwrap();
                let tree = service.create("bob", f.input("create")).await.unwrap();
                let pause = FinalScanPause(tokio::sync::Barrier::new(2));
                let life = service.lifecycle(&users, &pause);
                life.apply("bob", Archive, &request(&tree, "archive"), None)
                    .await
                    .unwrap();
                let tree = service.store.worktree(&tree.id).unwrap();
                let ticket = life
                    .review("bob", Remove, &request(&tree, "proposal"))
                    .await
                    .unwrap();
                let confirm = request(&tree, "confirm");
                let result = apply_during_scan(
                    &pause.0,
                    life.apply("alice", Remove, &confirm, Some(&ticket.ticket)),
                    || {
                        assert!(peer.store.remove_member(&f.project.0, revoked).unwrap());
                    },
                )
                .await;
                assert_eq!(result, Err(WorktreeError::Conflict), "revoked {revoked}");
                assert!(Path::new(&tree.path).is_dir());
                assert_eq!(git(&f.root, &["rev-parse", "HEAD"]), ticket.target_commit);
            }
        });
    }

    #[cfg(unix)]
    #[test]
    fn worktree_lifecycle_guards_unrelated_tracked_symlinks() {
        use std::os::unix::fs::symlink;
        run_test(async {
            let f = Fixture::new("");
            symlink(".", f.root.join("self")).unwrap();
            symlink("cycle", f.root.join("cycle")).unwrap();
            f.commit();
            let users = users();
            let service = f.service();
            let tree = service.create("alice", f.input("create")).await.unwrap();
            commit_change(Path::new(&tree.path), "safe");
            let life = service.lifecycle(&users, &Stop(true));
            let ticket = life
                .review("alice", Merge, &request(&tree, "proposal"))
                .await
                .unwrap();
            life.apply(
                "alice",
                Merge,
                &request(&tree, "confirm"),
                Some(&ticket.ticket),
            )
            .await
            .unwrap();
            assert_eq!(git(&f.root, &["rev-parse", "HEAD"]), ticket.source_commit);
            assert_eq!(fs::read_link(f.root.join("self")).unwrap(), Path::new("."));
            assert_eq!(
                fs::read_link(f.root.join("cycle")).unwrap(),
                Path::new("cycle")
            );
        });
    }

    #[cfg(unix)]
    #[test]
    fn worktree_lifecycle_guards_raw_names_and_directory_aliases() {
        use std::os::unix::{ffi::OsStrExt, fs::symlink};
        run_test(async {
            let f = Fixture::new("");
            #[cfg(not(target_os = "macos"))]
            fs::write(
                f.root.join(std::ffi::OsStr::from_bytes(b"other-\xff")),
                "existing",
            )
            .unwrap();
            f.commit();
            let users = users();
            let service = f.service();
            let a = service.create("alice", f.input("a")).await.unwrap();
            let b = service.create("alice", f.input("b")).await.unwrap();
            let path = Path::new(&a.path);
            let life = service.lifecycle(&users, &Stop(true));
            commit_change(path, "safe");
            let ticket = life
                .review("alice", Merge, &request(&a, "proposal"))
                .await
                .unwrap();
            life.apply(
                "alice",
                Merge,
                &request(&a, "confirm"),
                Some(&ticket.ticket),
            )
            .await
            .unwrap();
            assert_eq!(git(&f.root, &["rev-parse", "HEAD"]), ticket.source_commit);
            let records = service.store.private_worktree_records(None).unwrap();
            let blob = git(&f.root, &["rev-parse", "HEAD:file"]);
            assert!(Command::new("git")
                .current_dir(&f.root)
                .args(["update-index", "--add", "--cacheinfo", "100644", &blob])
                .arg(std::ffi::OsStr::from_bytes(b"raw-\xff"))
                .status()
                .unwrap()
                .success());
            let raw_tree = git(&f.root, &["write-tree"]);
            super::super::git::protect_checkouts(&f.root, &raw_tree, &records)
                .await
                .unwrap();
            fs::create_dir(path.join("alias")).unwrap();
            fs::write(path.join("alias/new-file"), "unexpected").unwrap();
            git(path, &["add", "alias/new-file"]);
            git(path, &["commit", "-m", "alias"]);
            let nested = Path::new(&b.path).join("nested");
            fs::create_dir(&nested).unwrap();
            for destination in [Path::new(&b.path), &nested] {
                symlink(destination, f.root.join("alias")).unwrap();
                assert_eq!(
                    super::super::git::protect_checkouts(
                        &f.root,
                        &git(path, &["rev-parse", "HEAD"]),
                        &records
                    )
                    .await,
                    Err(WorktreeError::Conflict)
                );
                assert!(!destination.join("new-file").exists());
                fs::remove_file(f.root.join("alias")).unwrap();
            }
            // A leaf has no symlink ancestor. Only directory identity ties it to B.
            symlink(&b.path, f.root.join("alias")).unwrap();
            git(
                &f.root,
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    "100644",
                    &blob,
                    "alias",
                ],
            );
            assert_eq!(
                super::super::git::protect_checkouts(&f.root, &raw_tree, &records).await,
                Err(WorktreeError::Conflict)
            );
        });
    }

    #[test]
    fn worktree_lifecycle_guards_restart_missing_repository() {
        restart_without_repository(false);
    }

    #[test]
    fn worktree_lifecycle_guards_restart_unauthorized_parent_repository() {
        restart_without_repository(true);
    }

    fn restart_without_repository(nested: bool) {
        use crate::projects::store::worktrees::LifecycleOperation;
        use aleph_protocol::worktrees::LifecycleSummary;
        run_test(async {
            for departed in [false, true] {
                let f = Fixture::new("");
                let parent = f.root.parent().unwrap();
                if nested {
                    git(parent, &["init", "-b", "main"]);
                    git(
                        parent,
                        &[
                            "-c",
                            "user.name=Test",
                            "-c",
                            "user.email=test@example.org",
                            "commit",
                            "--allow-empty",
                            "-m",
                            "outer",
                        ],
                    );
                }
                f.commit();
                let users = users();
                let service = f.service();
                service.store.add_member(&f.project.0, "bob").unwrap();
                let tree = service.create("bob", f.input("create")).await.unwrap();
                commit_change(Path::new(&tree.path), "change");
                let ticket = service
                    .lifecycle(&users, &Stop(true))
                    .review("bob", Merge, &request(&tree, "proposal"))
                    .await
                    .unwrap();
                let confirm = request(&tree, "confirm");
                let op = LifecycleOperation {
                    actor: "alice",
                    action: Merge,
                    request: &confirm,
                    ticket: Some(&ticket.ticket),
                };
                let frozen = service.store.begin_lifecycle(&tree, &op, None).unwrap();
                service.store.enter_lifecycle_commit(&frozen, &op).unwrap();
                if departed {
                    service.store.remove_member(&f.project.0, "bob").unwrap();
                }
                let moved = f.root.with_file_name("moved");
                let outer_head = nested.then(|| git(parent, &["rev-parse", "HEAD"]));
                if nested {
                    fs::create_dir(&moved).unwrap();
                    fs::rename(f.root.join(".git"), moved.join(".git")).unwrap();
                } else {
                    fs::rename(&f.root, &moved).unwrap();
                }
                let restart = f.service();
                assert!(restart
                    .store
                    .bind_workspace(&f.project.0, Some(&moved))
                    .is_err());
                if nested {
                    assert!(matches!(
                        restart.workspace("alice", &f.project),
                        Err(WorktreeError::Forbidden)
                    ));
                }
                if departed {
                    assert_eq!(
                        restart.reconcile("bob", &tree.id).await,
                        Err(WorktreeError::Forbidden)
                    );
                    assert_eq!(
                        restart
                            .lifecycle(&users, &Stop(true))
                            .reconcile_departed("bob", &tree.id)
                            .await,
                        Err(WorktreeError::Forbidden)
                    );
                    assert!(restart
                        .store
                        .bind_workspace(&f.project.0, Some(&moved))
                        .is_err());
                    restart
                        .lifecycle(&users, &Stop(true))
                        .reconcile_departed("alice", &tree.id)
                        .await
                        .unwrap();
                } else {
                    restart.reconcile_startup(&users).await.unwrap();
                }
                let saved = restart
                    .store
                    .lifecycle_replay::<LifecycleSummary>(&f.project, &op)
                    .unwrap()
                    .unwrap();
                assert_eq!(saved.state, WorktreeState::NeedsAttention);
                assert!(saved.diagnostic.unwrap().contains("interrupted"));
                assert_eq!(saved.path, tree.path);
                assert_eq!(
                    restart.store.worktree(&tree.id).unwrap().repository,
                    tree.repository
                );
                if let Some(head) = outer_head {
                    assert_eq!(git(parent, &["rev-parse", "HEAD"]), head);
                    assert!(!parent.join(".git/aleph-refs.lock").exists());
                    if departed {
                        assert_eq!(
                            restart
                                .lifecycle(&users, &Stop(true))
                                .reconcile_departed("alice", &tree.id)
                                .await,
                            Err(WorktreeError::Forbidden)
                        );
                    } else {
                        assert_eq!(
                            restart.reconcile("bob", &tree.id).await,
                            Err(WorktreeError::Forbidden)
                        );
                    }
                }
                restart
                    .store
                    .bind_workspace(&f.project.0, Some(&moved))
                    .unwrap();
                assert_eq!(git(&moved, &["rev-parse", "HEAD"]), ticket.target_commit);
            }
        });
    }

    #[cfg(unix)]
    #[test]
    fn worktree_lifecycle_guards_git_child_retains_lease() {
        use std::time::Duration;
        run_test(async {
            let f = Fixture::new("");
            let lock = f.root.join("lease");
            let started = f.root.join("started");
            let release = f.root.join("release");
            let fixture = async {
                let lease = super::super::git::lock(lock.clone()).await.unwrap();
                super::super::git::mutate(&f.root,&["-c", "alias.lease-test=!touch started && for n in 1 2 3 4 5; do test -e release && exit 0; sleep 1; done", "lease-test"], Some(&lease)).await.unwrap();
            };
            tokio::select! {
                _ = fixture => panic!("fixture ended before cancellation"),
                _ = async {while !started.exists() {tokio::time::sleep(Duration::from_millis(10)).await;}} => (),
            }
            // Dropping the Core-side future leaves the already spawned Git process alive.
            let peer = fs::File::open(&lock).unwrap();
            let blocked = peer.try_lock();
            fs::write(release, "").unwrap();
            assert!(matches!(blocked, Err(std::fs::TryLockError::WouldBlock)));
            tokio::time::timeout(Duration::from_secs(5), super::super::git::lock(lock))
                .await
                .unwrap()
                .unwrap();
        });
    }

    #[test]
    fn worktree_lifecycle_guards_live_process_blocks_recovery_until_crash() {
        use std::time::Duration;
        const CHILD_DB: &str = "ALEPH_TEST_LIFECYCLE_CHILD_DB";
        struct CommitPause(PathBuf);
        impl lifecycle::LifecycleResources for CommitPause {
            async fn stop(&self, _: &WorktreeSnapshot) -> Result<(), WorktreeError> {
                Ok(())
            }
            fn committing(&self) {
                fs::write(&self.0, "committing").unwrap();
                std::thread::sleep(Duration::from_secs(30));
                panic!("commit child was not stopped");
            }
        }
        run_test(async {
            let users = users();
            if let Some(db) = std::env::var_os(CHILD_DB) {
                let store = ProjectStore::new(Connection::open(&db).unwrap());
                // The child has a fresh process-local roster. Load only the fixture database.
                let members = store
                    .rosters()
                    .unwrap()
                    .into_iter()
                    .flat_map(|(id, users)| users.into_iter().map(move |user| (id.clone(), user)));
                use crate::projects::roster::{publish, RosterSnapshot};
                publish(RosterSnapshot::from_pairs(members));
                let tree = store
                    .worktree(&store.active_worktrees().unwrap()[0])
                    .unwrap();
                let service = WorktreeService::new(Arc::new(store));
                let pause = CommitPause(Path::new(&db).with_extension("ready"));
                let life = service.lifecycle(&users, &pause);
                let ticket = life
                    .review("alice", Merge, &request(&tree, "proposal"))
                    .await
                    .unwrap();
                life.apply(
                    "alice",
                    Merge,
                    &request(&tree, "confirm"),
                    Some(&ticket.ticket),
                )
                .await
                .unwrap();
                unreachable!();
            }
            let f = Fixture::new("");
            // Windows cannot rename a checkout containing an open lifecycle lock.
            #[cfg(windows)]
            git(&f.root, &["init", "--separate-git-dir", "../meta"]);
            f.commit();
            let service = f.service();
            let tree = service.create("alice", f.input("create")).await.unwrap();
            commit_change(Path::new(&tree.path), "pending");
            let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
                .arg("worktree_lifecycle_guards_live_process_blocks_recovery_until_crash")
                .env(CHILD_DB, &f.db)
                // Keep the killed child's incomplete libtest output out of the parent log.
                .stdout(std::process::Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            tokio::time::timeout(Duration::from_secs(15), async {
                while !f.db.with_extension("ready").exists() {
                    assert!(child.try_wait().unwrap().is_none());
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            let moved = f.root.with_file_name("moved");
            fs::rename(&f.root, &moved).unwrap();
            fs::create_dir(&f.root).unwrap();
            git(&f.root, &["init", "-b", "main"]);
            let recovery = service.reconcile("alice", &tree.id);
            tokio::pin!(recovery);
            let blocked = tokio::time::timeout(Duration::from_millis(300), &mut recovery).await;
            let binding = service.store.bind_workspace(&f.project.0, Some(&moved));
            child.kill().await.unwrap();
            assert!(blocked.is_err() && binding.is_err());
            let recovered = tokio::time::timeout(Duration::from_secs(5), recovery)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(recovered.state, WorktreeState::NeedsAttention);
            assert!(recovered.diagnostic.unwrap().contains("interrupted"));
            service
                .store
                .bind_workspace(&f.project.0, Some(&moved))
                .unwrap();
            assert_eq!(git(&moved, &["rev-parse", "HEAD"]), tree.base_commit);
        });
    }

    #[test]
    fn worktree_lifecycle_guards_bounded_review_patch() {
        use aleph_client::local_ipc::{parse_desktop_response, DesktopReply};
        run_test(async {
            let f = Fixture::new("");
            f.commit();
            let users = users();
            let service = f.service();
            let tree = service.create("alice", f.input("create")).await.unwrap();
            let path = Path::new(&tree.path);
            fs::write(path.join("a.bin"), b"\0binary").unwrap();
            fs::write(path.join("bad"), b"invalid:\xff\n").unwrap();
            let body = "测试\t\"\\".repeat(125_000);
            fs::write(path.join("large"), format!("{body}\nend-marker\n")).unwrap();
            git(path, &["add", "."]);
            git(path, &["commit", "-m", "large"]);
            let life = service.lifecycle(&users, &Stop(true));
            let ticket = life
                .review("alice", Merge, &request(&tree, "proposal"))
                .await
                .unwrap();
            let mut cursor = None;
            let mut all = String::new();
            loop {
                let page = life
                    .patch("alice", &f.project, &ticket.ticket, cursor)
                    .await
                    .unwrap();
                assert!(
                    page.patch.as_ref().unwrap().len() <= aleph_client::local_ipc::MAX_STRING_BYTES
                );
                let response =
                    serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": &page}).to_string();
                assert!(response.len() < 1_048_000);
                parse_desktop_response(&response, |_| {
                    Some(DesktopReply::for_method("worktrees.reviews"))
                })
                .unwrap();
                assert!(page.lossy && page.binary && !page.truncated);
                all.push_str(page.patch.as_deref().unwrap());
                cursor = page.next_cursor;
                if cursor.is_none() {
                    break;
                }
                assert_eq!(cursor, Some(all.len()));
            }
            assert!(
                all.contains("invalid:\u{fffd}")
                    && all.contains(&body)
                    && all.contains("+end-marker")
            );
            assert!(life
                .patch("alice", &f.project, &ticket.ticket, Some(usize::MAX))
                .await
                .is_err());
            fs::write(path.join("large"), "x".repeat(3 * 1024 * 1024)).unwrap();
            git(path, &["commit", "-am", "too large"]);
            let second = life
                .review("alice", Merge, &request(&tree, "proposal-2"))
                .await
                .unwrap();
            assert!(
                life.patch("alice", &f.project, &second.ticket, None)
                    .await
                    .unwrap()
                    .truncated
            );
        });
    }

    #[test]
    fn worktree_lifecycle_guards_rebind_after_scan() {
        run_test(async {
            for action in [Merge, Remove] {
                let f = Fixture::new("");
                f.commit();
                // A second Fixture would replace the process-wide roster before create.
                let other = f.root.with_file_name("replacement");
                git(&f.root, &["clone", ".", "../replacement"]);
                let users = users();
                let service = f.service();
                let binder = f.service();
                let mut tree = service.create("alice", f.input("create")).await.unwrap();
                let pause = ScanPause(tokio::sync::Barrier::new(2));
                let life = service.lifecycle(&users, &pause);
                commit_change(Path::new(&tree.path), "change");
                if action == Remove {
                    life.apply("alice", Archive, &request(&tree, "archive"), None)
                        .await
                        .unwrap();
                    tree = service.store.worktree(&tree.id).unwrap();
                }
                let ticket = life
                    .review("alice", action, &request(&tree, "proposal"))
                    .await
                    .unwrap();
                let confirmation = request(&tree, "confirm");
                let result = apply_during_scan(
                    &pause.0,
                    life.apply("alice", action, &confirmation, Some(&ticket.ticket)),
                    || {
                        binder
                            .store
                            .bind_workspace(&f.project.0, Some(&other))
                            .unwrap();
                    },
                )
                .await;
                assert!(result.is_err());
                assert!(Path::new(&tree.path).exists());
                assert_eq!(git(&f.root, &["rev-parse", "HEAD"]), ticket.target_commit);
            }
        });
    }

    #[test]
    fn worktree_lifecycle_guards_restart_replays_each_interrupted_action() {
        use crate::projects::store::worktrees::LifecycleOperation;
        use aleph_protocol::worktrees::LifecycleSummary;
        run_test(async {
            for (action, landed) in [
                (Merge, true),
                (Merge, false),
                (Archive, false),
                (Restore, false),
                (Remove, false),
            ] {
                let f = Fixture::new("");
                f.commit();
                let users = users();
                let service = f.service();
                let life = service.lifecycle(&users, &Stop(true));
                let mut tree = service.create("alice", f.input("create")).await.unwrap();
                commit_change(Path::new(&tree.path), "change");
                if matches!(action, Remove | Restore) {
                    life.apply("alice", Archive, &request(&tree, "archive"), None)
                        .await
                        .unwrap();
                    tree = service.store.worktree(&tree.id).unwrap();
                }
                let ticket = if matches!(action, Merge | Remove) {
                    Some(
                        life.review("alice", action, &request(&tree, "proposal"))
                            .await
                            .unwrap(),
                    )
                } else {
                    None
                };
                let confirmation = request(&tree, "confirm");
                let op = LifecycleOperation {
                    actor: "alice",
                    action,
                    request: &confirmation,
                    ticket: ticket.as_ref().map(|r| r.ticket.as_str()),
                };
                let frozen = service.store.begin_lifecycle(&tree, &op, None).unwrap();
                if matches!(action, Merge | Remove) {
                    service.store.enter_lifecycle_commit(&frozen, &op).unwrap();
                    assert!(f
                        .service()
                        .store
                        .bind_workspace(&f.project.0, None)
                        .is_err());
                }
                if landed {
                    git(
                        &f.root,
                        &[
                            "merge",
                            "--ff-only",
                            &ticket.as_ref().unwrap().source_commit,
                        ],
                    );
                }
                let restart = f.service();
                restart.reconcile_startup(&users).await.unwrap();
                let saved = restart
                    .store
                    .lifecycle_replay::<LifecycleSummary>(&f.project, &op)
                    .unwrap()
                    .unwrap();
                let replay = restart
                    .lifecycle(&users, &Stop(true))
                    .apply("alice", action, &confirmation, op.ticket)
                    .await;
                if landed {
                    assert_eq!(saved.state, WorktreeState::Ready);
                    assert_eq!(replay.unwrap(), saved);
                } else {
                    assert_eq!(saved.state, WorktreeState::NeedsAttention);
                    assert!(saved.diagnostic.as_deref().unwrap().contains("interrupted"));
                    assert_eq!(replay, Err(WorktreeError::Conflict));
                    assert_eq!(git(&f.root, &["rev-parse", "HEAD"]), tree.base_commit);
                }
                assert!(Path::new(&tree.path).exists());
                restart.store.bind_workspace(&f.project.0, None).unwrap();
            }
        });
    }

    #[test]
    fn worktree_lifecycle_guards_review_patch_and_redacted_removal_risks() {
        run_test(async {
            let f = Fixture::new("");
            f.commit();
            let users = users();
            let service = f.service();
            service.store.add_member(&f.project.0, "bob").unwrap();
            let tree = service.create("bob", f.input("create")).await.unwrap();
            let path = Path::new(&tree.path);
            commit_change(path, "reviewed");
            let life = service.lifecycle(&users, &Stop(true));
            let review = life
                .review("bob", Merge, &request(&tree, "review"))
                .await
                .unwrap();
            commit_change(path, "private");
            let patch = life
                .patch("alice", &f.project, &review.ticket, None)
                .await
                .unwrap();
            let patch = patch.patch.unwrap();
            assert!(
                patch.contains("+reviewed")
                    && patch.contains("-original")
                    && !patch.contains("private")
            );
            assert!(life
                .patch("bob", &f.project, &review.ticket, None)
                .await
                .is_err());
            life.apply("bob", Archive, &request(&tree, "archive"), None)
                .await
                .unwrap();
            assert!(life
                .patch("alice", &f.project, &review.ticket, None)
                .await
                .is_err());
            let archived = service.store.worktree(&tree.id).unwrap();
            configure_ignore(path, "sensitive-name");
            fs::write(path.join("sensitive-name"), "secret").unwrap();
            let removal = life
                .review("bob", Remove, &request(&archived, "remove"))
                .await
                .unwrap();
            assert!(
                removal.changes.contains("ignored") && !removal.changes.contains("sensitive-name")
            );
            assert!(life
                .apply(
                    "alice",
                    Remove,
                    &request(&archived, "confirm"),
                    Some(&removal.ticket)
                )
                .await
                .is_err());
            let queue = life.reviews("alice", &f.project).unwrap();
            assert_eq!(queue.failures[0].ticket, removal.ticket);
            assert!(queue.failures[0].reason.contains("ignored"));
            assert!(!serde_json::to_string(&queue)
                .unwrap()
                .contains("sensitive-name"));
            service.store.remove_member(&f.project.0, "bob").unwrap();
            let departed = life.reviews("alice", &f.project).unwrap();
            assert!(!serde_json::to_string(&departed)
                .unwrap()
                .contains("sensitive-name"));
            assert_eq!(
                fs::read_to_string(path.join("sensitive-name")).unwrap(),
                "secret"
            );
        });
    }
}
