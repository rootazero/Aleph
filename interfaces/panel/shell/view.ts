import type { Translator } from "../i18n";
// The shape `PanelModel.view` returns (`src/lib.rs`).

import { PanelModel } from "aleph/panel";
import type { ConnectionState } from "./sdk";

export type ViewId = "files" | "canvas" | "research" | "browser" | "design" | "tray" | "activity" | "approvals" | "sheet" | "design_draft" | "document" | "trade" | "catalog";
export type WorkspaceViewSpec = Readonly<{
  id: ViewId;
  room?: Readonly<{ projectId: string; sessionKey: string; roomGeneration: number; connectionGeneration: number }>;
  label: string;
  renderer: "native" | "webview_html" | "webview_origin" | "pixel_stream";
  status: PanelTab["status"];
  reason: string | null;
  documentKind: string;
  accepts: readonly string[];
  context: readonly ("session" | "project" | "subject" | "run")[];
  availability: "session" | "desktop_ipc" | "tray_feature";
  capability: string;
  permissions: readonly string[];
}>;

export function projectPanelView(snapshot: unknown, stored: string | null, state: ConnectionState, generation: number, revision = 0): PanelView {
  return PanelModel.view(snapshot, stored, {
    connected: state.state === "connected",
    workspace_v1: state.workspace_v1,
    workspace_apps_v1: state.workspace_apps_v1,
    workspace_selection_v2: state.workspace_selection_v2,
    workspace_selection_v3: state.workspace_selection_v3,
    workspace_selection_v3_paragraph: state.workspace_selection_v3_paragraph,
    workspace_selection_v3_time: state.workspace_selection_v3_time,
    workspace_selection_v4: state.workspace_selection_v4,
    workspace_design_review_v1: state.workspace_design_review_v1,
    workspace_tray: state.workspace_tray,
    native_browser_workspace: state.native_browser_workspace,
    generation, revision,
  }) as PanelView;
}

export type PanelTab = {
  key: string;
  label: string;
  icon: string;
  status: "enabled" | "disabled" | "incompatible" | "failed";
  statusDetail: string | null;
  permissions: string[];
  sourceKey: { plugin_id: string; tab_id: string };
  integrity: string | null;
  renderer: "tsx" | "dom";
};

export type Slot = {
  key: string;
  state: "live" | "unavailable";
  renderer: "tsx" | "dom";
};

export type LayoutSave = "idle" | "saving" | "saved" | "failed" | "unread";

export type PanelView = {
  revision: number;
  projectGeneration: number;
  voiceAvailable: boolean;
  prDelegationAvailable: boolean;
  workspace: readonly WorkspaceViewSpec[];
  tabs: PanelTab[];
  slots: Slot[];
  layout: { order: string[]; hidden: string[]; active: string | null };
  stored: string;
  repair: "corrupt" | "unknown_version" | null;
  projectionError: string | null;
};

const tabNames: Record<string, (t: Translator) => string> = {
  "aleph:overview": t => t("shell.panel.tab_overview"),
  "aleph:chat": t => t("shell.panel.tab_chat"),
  "aleph:projects": t => t("shell.panel.tab_projects"),
  "aleph:agents": t => t("shell.panel.tab_agents"),
  "aleph:teams": t => t("shell.panel.tab_teams"),
  "aleph:memory-nebula": t => t("shell.panel.tab_memory_nebula"),
  "aleph:terminal": t => t("shell.panel.tab_terminal"),
};

export function localizedTabLabel(key: string, label: string, t: Translator): string {
  return tabNames[key]?.(t) ?? label;
}

export function tabLabel(view: PanelView | null, key: string, t: Translator): string {
  return localizedTabLabel(key, view?.tabs.find((tab) => tab.key === key)?.label ?? key, t);
}
