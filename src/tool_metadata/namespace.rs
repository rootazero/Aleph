pub(crate) const TOOL_NAMESPACES: &[&str] = &[
    "session", "agent", "cron", "skill", "vault", "memory", "image", "plugin", "team", "task",
];

pub(crate) fn tool_namespace(name: &str) -> Option<&'static str> {
    let (prefix, _) = name.split_once('_')?;
    TOOL_NAMESPACES.iter().copied().find(|ns| *ns == prefix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespace_requires_a_known_prefix_followed_by_underscore() {
        for &namespace in TOOL_NAMESPACES {
            assert_eq!(
                tool_namespace(&format!("{namespace}_manage")),
                Some(namespace)
            );
            assert_eq!(tool_namespace(namespace), None);
        }
        for name in ["cronmanage", "croné_manage", "other_manage", "_cron"] {
            assert_eq!(tool_namespace(name), None);
        }
    }
}
