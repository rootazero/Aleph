// The shape `PanelModel.view` returns (`src/lib.rs`).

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

export type LayoutRow = {
  key: string;
  label: string;
  available: boolean;
  hidden: boolean;
  canMoveUp: boolean;
  canMoveDown: boolean;
};

export type LayoutSave = "idle" | "saving" | "saved" | "failed" | "unread";

export type PanelView = {
  revision: number;
  projectGeneration: number;
  tabs: PanelTab[];
  slots: Slot[];
  layout: { order: string[]; hidden: string[]; active: string | null };
  layoutRows: LayoutRow[];
  stored: string;
  repair: "corrupt" | "unknown_version" | null;
  projectionError: string | null;
};
