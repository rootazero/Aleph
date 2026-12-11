use super::*;

#[test]
fn new_creates_top_level() {
    let ctx = ChainContext::new();
    assert_eq!(ctx.depth, 0);
    assert_eq!(ctx.max_depth, 5);
    assert!(!ctx.chain_id.is_empty());
    assert!(ctx.is_root());
}

#[test]
fn child_increments_depth() {
    let root = ChainContext::new();
    let child = root.child().expect("child should be Some");
    assert_eq!(child.depth, 1);
    assert_eq!(child.chain_id, root.chain_id);
    assert_eq!(child.max_depth, root.max_depth);
    assert!(!child.is_root());
}

#[test]
fn child_chain_preserves_through_levels() {
    let root = ChainContext::new();
    let c1 = root.child().unwrap();
    let c2 = c1.child().unwrap();
    let c3 = c2.child().unwrap();
    assert_eq!(c3.depth, 3);
    assert_eq!(c3.chain_id, root.chain_id);
}

#[test]
fn child_returns_none_at_max_depth() {
    // `with_max_depth` was deleted (zero non-test callers); build the
    // shallow-cap fixture from the public fields instead.
    let root = ChainContext {
        max_depth: 2,
        ..ChainContext::new()
    };
    let c1 = root.child().expect("0→1 should succeed");
    assert_eq!(c1.depth, 1);
    let c2 = c1.child().expect("1→2 should succeed");
    assert_eq!(c2.depth, 2);
    let c3 = c2.child();
    assert!(c3.is_none(), "2→3 should be None (max_depth=2)");
}

#[test]
fn unique_chain_ids() {
    let a = ChainContext::new();
    let b = ChainContext::new();
    assert_ne!(a.chain_id, b.chain_id);
}
