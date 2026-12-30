#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CatalogAccess {
    pub(crate) v1: bool,
    pub(crate) v2: bool,
}

impl CatalogAccess {
    pub(crate) fn allows(self, version: u32) -> bool {
        aleph_protocol::workbench::catalog::can_present_catalog(version, self.v1, self.v2)
    }
}
