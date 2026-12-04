use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::browser_live::{HumanInputEvent, ViewportCssPx};

pub const BROWSER_WORKSPACE_METHOD: &str = "browser.workspace";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkspaceRequest {
    List,
    Open {
        url: String,
    },
    Tab {
        tab: Uuid,
        generation: u64,
        command: TabCommand,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum TabCommand {
    Frame,
    Navigate {
        url: String,
    },
    Reload,
    RecoverChromium,
    Input {
        document_epoch: u64,
        event: HumanInputEvent,
    },
    Close,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkspaceReply {
    Tabs {
        tabs: Vec<WorkspaceTab>,
    },
    Tab {
        tab: WorkspaceTab,
    },
    Frame {
        tab: WorkspaceTab,
        frame: WorkspaceFrame,
    },
    Closed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceTab {
    pub id: Uuid,
    pub generation: u64,
    pub engine: String,
    pub url: String,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceFrame {
    pub document_epoch: u64,
    pub viewport: ViewportCssPx,
    pub jpeg_base64_chunks: Vec<String>,
}
