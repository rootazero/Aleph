import type { MessageRef } from "../i18n";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { RpcError, type PanelSdk } from "./sdk";

export type CapabilityGroupMember = {
  id: string;
  native_enabled: boolean;
  effective_enabled: boolean;
  provider: string;
  status?: string;
  outcome?: string;
  error?: string;
};

export type CapabilitySetting = {
  id: string;
  kind: string;
  category: string;
  label: string;
  origin: string;
  scope?: string;
  aliases: string[];
  configured_enabled: boolean;
  effective_enabled: boolean;
  runtime_state: string;
  blocked_reason?: string;
  editable: boolean;
  revision: string;
  description?: string;
  param_hint?: string;
  group?: string;
  members?: CapabilityGroupMember[];
};

export type CapabilitySettingReceipt = {
  item: CapabilitySetting;
  outcome: "applied" | "restart_required" | "apply_failed" | "unchanged";
  message?: string;
};

export async function capabilitySettings(sdk: PanelSdk): Promise<CapabilitySetting[]> {
  const result = await sdk.invoke("capabilities.settings.list") as { items?: CapabilitySetting[] };
  if (!Array.isArray(result?.items)) throw new Error("Gateway returned unreadable capability settings.");
  return result.items;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function isCapabilitySetting(value: unknown): value is CapabilitySetting {
  if (!isRecord(value)) return false;
  return typeof value.id === "string" && typeof value.kind === "string" &&
    typeof value.category === "string" && typeof value.label === "string" &&
    typeof value.origin === "string" && (value.scope === undefined || typeof value.scope === "string") &&
    Array.isArray(value.aliases) && value.aliases.every((alias) => typeof alias === "string") &&
    typeof value.configured_enabled === "boolean" && typeof value.effective_enabled === "boolean" &&
    typeof value.runtime_state === "string" &&
    (value.blocked_reason === undefined || typeof value.blocked_reason === "string") &&
    typeof value.editable === "boolean" && typeof value.revision === "string";
}

export async function setCapabilitySetting(
  sdk: PanelSdk, item: CapabilitySetting, enabled: boolean,
): Promise<CapabilitySettingReceipt> {
  const result = await sdk.invoke("capabilities.settings.set", {
    id: item.id, enabled, revision: item.revision, idempotency_key: newIdempotencyKey(),
  }) as unknown;
  const outcomes = ["applied", "restart_required", "apply_failed", "unchanged"];
  if (!isRecord(result) || !isCapabilitySetting(result.item) || result.item.id !== item.id ||
    typeof result.outcome !== "string" || !outcomes.includes(result.outcome) ||
    (result.outcome !== "apply_failed" && result.item.configured_enabled !== enabled) ||
    (result.message !== undefined && typeof result.message !== "string")) {
    throw new Error("Gateway returned an unreadable capability receipt.");
  }
  return result as CapabilitySettingReceipt;
}

export function capabilityRevisionConflict(error: unknown): boolean {
  if (!(error instanceof RpcError) || typeof error.data !== "object" || error.data === null) return false;
  return "kind" in error.data && error.data.kind === "revision_conflict";
}

export function capabilityReceiptMessage(receipt: CapabilitySettingReceipt): string | MessageRef {
  if (receipt.outcome === "applied" && receipt.item.members?.some(member => member.outcome === "pending")) {
    return { key: "capabilities.panel.saved_member_transitions_are_in_progress", args: undefined };
  }
  if (receipt.message) return receipt.message;
  switch (receipt.outcome) {
    case "applied": return { key: "capabilities.panel.saved", args: undefined };
    case "unchanged": return { key: "capabilities.panel.already_saved", args: undefined };
    case "restart_required": return { key: "capabilities.panel.saved_restart_the_gateway_to_apply_this_change", args: undefined };
    case "apply_failed": return { key: "capabilities.panel.saved_the_gateway_could_not_apply_this_change", args: undefined };
  }
}
