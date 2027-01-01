use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeLimits {
    pub memory_bytes: u64,
    pub startup_ms: u64,
    pub unresponsive_ms: u64,
    pub max_instances: u16,
}

impl Default for RuntimeLimits {
    fn default() -> Self {
        Self {
            memory_bytes: 256 * 1024 * 1024,
            startup_ms: 5000,
            unresponsive_ms: 2000,
            max_instances: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RuntimeSupport {
    pub isolated: bool,
    pub offline: bool,
    pub bounded: bool,
    pub terminable: bool,
}

impl RuntimeSupport {
    pub fn runnable(&self) -> bool {
        self.isolated && self.offline && self.bounded && self.terminable
    }
}

/// Local input assembled from Core-authorized data. Pages cannot supply a wire request.
///
/// ```compile_fail,E0277
/// use aleph_browser_provider_ipc::RuntimeInput;
/// fn accepts_page_data<T: serde::de::DeserializeOwned>() {}
/// accepts_page_data::<RuntimeInput>();
/// ```
///
/// ```compile_fail,E0277
/// use aleph_browser_provider_ipc::RuntimeInput;
/// fn send_request<T: serde::Serialize>() {}
/// send_request::<RuntimeInput>();
/// ```
pub struct RuntimeInput {
    pub instance: String,
    pub assets: BTreeMap<String, Vec<u8>>,
    pub snapshot: Vec<u8>,
    pub limits: RuntimeLimits,
}

#[cfg(test)]
mod tests {
    use super::{RuntimeLimits, RuntimeSupport};

    #[test]
    fn application_requires_all_guarantees() {
        for mask in 0..16 {
            let support = RuntimeSupport {
                isolated: mask & 1 != 0,
                offline: mask & 2 != 0,
                bounded: mask & 4 != 0,
                terminable: mask & 8 != 0,
            };
            assert_eq!(support.runnable(), mask == 15, "mask {mask:04b}");
        }
    }

    #[test]
    fn application_initial_limits() {
        let limits = RuntimeLimits::default();
        assert_eq!(limits.memory_bytes, 256 * 1024 * 1024);
        assert_eq!(limits.startup_ms, 5000);
        assert_eq!(limits.unresponsive_ms, 2000);
        assert_eq!(limits.max_instances, 1);
    }
}
