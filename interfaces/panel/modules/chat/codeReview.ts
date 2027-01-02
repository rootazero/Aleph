import { signal, type Signal } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import type { EvidenceOwner } from "./workspaceReferences";
import { sameResource } from "./workspaceReferences";
import { isRevision } from "./workspaceReads";
import type { CatalogKey } from "./workbenchDraft";

export type CodeReference = { owner: EvidenceOwner; revision: string; roles: ("diff" | "diagnostic" | "verification")[] };

export function reviewAllowed(sdk: PanelSdk, session: string) {
  return sdk.workspaceViews().some(v => v.id === "catalog" && v.status === "enabled" &&
    (!v.room || v.room.sessionKey === session) && v.permissions?.includes("workbench.create"));
}

function request(session: string, session_instance: string, refs: CodeReference[], label: string) {
  const key: CatalogKey = { kind: "surface", session, id: newIdempotencyKey() };
  const references = refs.map(({ owner, revision }, i) => ({ id: `r${i}`, revision,
    key: { kind: "evidence", session, id: owner.message } }));
  const components = [...refs.flatMap(({ roles }, i) => roles.map(role => ({ type: "embed", id: `${role}${i}`,
    reference: references[i].id, role }))), { type: "input", id: "notes", label }];
  const body = { kind: "surface", catalog_version: 2, surface_kind: "dashboard", complete: true,
    references, components, inputs: {}, layout: components.map(({ id }) => ({ id })) };
  return { session_instance, request_id: newIdempotencyKey(), document: { key, revision: "0", body }, evidence: refs.map(r => r.owner) };
}

function evidenceSignature(refs: CodeReference[]) {
  return JSON.stringify(refs.map(({ owner, revision, roles }) =>
    JSON.stringify([owner.session, owner.run, owner.message, owner.call, revision, [...roles].sort()])).sort());
}

type ReviewRequest = { signature: string; create: ReturnType<typeof request>; confirmed?: boolean; pending?: boolean };
export type CodeReview = { changed: Signal<string | null>; request?: ReviewRequest };

export function reviewSlot(sdk: PanelSdk, session: string, instance: string, project: string, run: string) {
  const { endpoint, subject } = sdk.connection();
  const slot = sdk.sheetMemory?.(session, JSON.stringify(["code-review", endpoint, subject, project, instance, run]));
  if (!slot) return;
  slot.view = "catalog";
  return slot.codeReview ??= { changed: signal<string | null>(null) };
}

export async function reviewKey(sdk: PanelSdk, session: string, instance: string, slot: CodeReview,
  refs: CodeReference[], label: string, confirmation: string | null, current: () => boolean) {
  const signature = evidenceSignature(refs);
  if (slot.changed() !== confirmation) return;
  if (confirmation !== null) {
    if (confirmation !== signature) {
      slot.changed.set(signature);
      return "changed";
    }
    slot.changed.set(null);
  }
  // Keep the exact request across remounts and uncertain replies. Only Core confirms creation.
  const retry = !!slot.request;
  const review: ReviewRequest = slot.request ??= { signature, create: request(session, instance, refs, label) };
  const { create } = review, { key } = create.document;
  if (review.pending) return;
  if (review.confirmed) return key;
  review.pending = true;
  try {
    const prior = retry ? await sdk.invokeOnConnection("workbench.receipt", { key, request_id: create.request_id }) : null;
    if (!current() || slot.request !== review) return;
    if (prior === null && signature !== review.signature) {
      slot.request = undefined;
      slot.changed.set(signature);
      return "changed";
    }
    const receipt = (prior === null ? await sdk.invokeOnConnection("workbench.create", create) : prior) as {
      key: CatalogKey; request_id: string; revision: string };
    if (!current() || slot.request !== review) return;
    if (!receipt?.key || !sameResource(receipt.key, key) || receipt.request_id !== create.request_id ||
      !isRevision(receipt.revision) || receipt.revision === "0") throw new Error("Invalid review receipt");
    review.confirmed = true;
    return key;
  } finally { review.pending = false; }
}
