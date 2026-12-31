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

export type CodeReview = { signature: string; create: ReturnType<typeof request>; confirmed?: boolean; pending?: boolean };

export async function reviewKey(sdk: PanelSdk, session: string, instance: string, project: string, run: string,
  refs: CodeReference[], label: string, current: () => boolean) {
  const { endpoint, subject } = sdk.connection();
  const slot = sdk.sheetMemory?.(session, JSON.stringify(["code-review", endpoint, subject, project, instance, run]));
  if (!slot) return;
  slot.view = "catalog";
  // Keep the exact request across remounts and uncertain replies. Only Core confirms creation.
  const retry = !!slot.codeReview;
  const signature = evidenceSignature(refs);
  const review: CodeReview = slot.codeReview ??= { signature, create: request(session, instance, refs, label) };
  const { create } = review, { key } = create.document;
  if (review.pending) return;
  if (review.confirmed) return key;
  review.pending = true;
  try {
    const prior = retry ? await sdk.invokeOnConnection("workbench.receipt", { key, request_id: create.request_id }) : null;
    if (!current() || slot.codeReview !== review) return;
    if (prior === null && signature !== review.signature) {
      slot.codeReview = undefined;
      return "changed";
    }
    const receipt = (prior === null ? await sdk.invokeOnConnection("workbench.create", create) : prior) as {
      key: CatalogKey; request_id: string; revision: string };
    if (!current() || slot.codeReview !== review) return;
    if (!receipt?.key || !sameResource(receipt.key, key) || receipt.request_id !== create.request_id ||
      !isRevision(receipt.revision) || receipt.revision === "0") throw new Error("Invalid review receipt");
    review.confirmed = true;
    return key;
  } finally { review.pending = false; }
}
