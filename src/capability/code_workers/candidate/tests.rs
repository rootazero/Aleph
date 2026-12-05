use super::*;

async fn git(root: &Path, args: &[&str]) -> String {
    let bytes = git_bytes(root, None, args, GIT_METADATA_LIMIT)
        .await
        .unwrap();
    String::from_utf8(bytes).unwrap().trim().to_owned()
}

async fn repository() -> (tempfile::TempDir, Checkout) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "--quiet"]).await;
    git(root, &["config", "user.email", "worker@test.invalid"]).await;
    git(root, &["config", "user.name", "Worker Candidate Test"]).await;
    std::fs::write(root.join(".gitignore"), "ignored*.txt\n").unwrap();
    std::fs::write(root.join("tracked.txt"), "base\n").unwrap();
    git(root, &["add", "."]).await;
    git(root, &["commit", "--no-gpg-sign", "-m", "base"]).await;
    let checkout = Checkout::resolve(root).await.unwrap();
    (directory, checkout)
}

#[tokio::test]
async fn snapshot_includes_committed_dirty_and_binary_changes() {
    let (_repo, base) = repository().await;
    let worker = crate::sandbox::worktree::create_at(&base.root, &base.head, "candidate", None)
        .await
        .unwrap();
    let root = worker.path();
    std::fs::write(root.join("tracked.txt"), "committed\n").unwrap();
    std::fs::write(
        root.join("ignored-committed.txt"),
        "committed ignored file\n",
    )
    .unwrap();
    git(root, &["add", "-f", "ignored-committed.txt"]).await;
    git(root, &["commit", "--no-gpg-sign", "-am", "worker progress"]).await;
    std::fs::write(root.join("ignored-staged.txt"), "staged ignored file\n").unwrap();
    git(root, &["add", "-f", "ignored-staged.txt"]).await;
    std::fs::write(root.join("new.bin"), [0, 255, 42, 0]).unwrap();
    std::fs::write(root.join("ignored.txt"), "leave outside the candidate\n").unwrap();
    let before = git(root, &["write-tree"]).await;
    let checkout = Checkout::resolve(root).await.unwrap();
    assert_eq!(checkout.repository, base.repository);
    assert_ne!(checkout.head, base.head);

    let candidate = snapshot(&checkout, &base, 65536).await.unwrap().unwrap();
    assert_eq!(git(root, &["write-tree"]).await, before);
    let text = std::str::from_utf8(&candidate.patch).unwrap();
    assert!(text.contains("+committed"));
    assert!(text.contains("GIT binary patch"));
    assert!(text.contains("+committed ignored file"));
    assert!(text.contains("+staged ignored file"));
    assert!(!text.contains("ignored.txt"));
    assert_ne!(candidate.tree, before);
    worker.cleanup().await.unwrap();

    use crate::capability::code_workers::apply::{applied, apply, ApplyError};

    assert!(!applied(&base.root, &base, &candidate.tree).await.unwrap());
    let untracked = base.root.join("local.txt");
    std::fs::write(&untracked, "unsaved user data").unwrap();
    assert!(matches!(
        apply(&base.root, &base, &candidate, &Default::default()).await,
        Err(ApplyError::Dirty)
    ));
    std::fs::remove_file(untracked).unwrap();
    let cancelled = tokio_util::sync::CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        apply(&base.root, &base, &candidate, &cancelled).await,
        Err(ApplyError::Cancelled)
    ));
    let cancel = tokio_util::sync::CancellationToken::new();
    apply(&base.root, &base, &candidate, &cancel).await.unwrap();
    assert!(applied(&base.root, &base, &candidate.tree).await.unwrap());
    std::fs::write(base.root.join("tracked.txt"), "new user edit").unwrap();
    assert!(!applied(&base.root, &base, &candidate.tree).await.unwrap());
    assert_eq!(git(&base.root, &["write-tree"]).await, candidate.tree);
    assert_eq!(git(&base.root, &["rev-parse", "HEAD"]).await, base.head);
    assert_eq!(
        std::fs::read(base.root.join("new.bin")).unwrap(),
        [0, 255, 42, 0]
    );
}

#[tokio::test]
async fn empty_oversize_and_wrong_repository_are_distinct() {
    let (_repo, base) = repository().await;
    let (_other, other) = repository().await;
    assert!(matches!(
        snapshot(&other, &base, 65536).await,
        Err(CandidateError::InvalidOutput(_))
    ));
    assert!(snapshot(&base, &base, 65536).await.unwrap().is_none());
    std::fs::write(base.root.join("tracked.txt"), "modified").unwrap();
    assert!(matches!(
        snapshot(&base, &base, 10).await,
        Err(CandidateError::Oversize { limit: 10 })
    ));
}
