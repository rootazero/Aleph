import { MessageError, messageSignal, type Translator } from "../../i18n";
import { Canvas, cleanup, Clipboard, effect, host, keymap, Image, OffscreenCanvas, Path2D, Picker, platform, signal, Text, View, WebView, type CanvasRenderingContext2D, type GestureResponderEvent, type WebViewProps, type WebViewRef } from "nsh";
import { PanelAction, PanelInput } from "../../ui";
import type { Viewport } from "./Workbench";
import { CanvasModel, PanelModel } from "aleph/panel";
import { BrowserPanelButton } from "../../shell/BrowserPanelButton";
import { PERMISSION_DENIED, RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import { encodeBase64, MAX_ATTACHMENT_BYTES, MAX_ATTACHMENT_COUNT } from "./draftAttachments";
import { CanvasDecks, type CanvasDeck } from "./CanvasDecks";
import { inkGeometry, playableDeckFrames, presentationClip, presentationViewport, type InkPoint } from "./canvasGeometry";
import { canvasArrow, canvasExportBounds, canvasLabel, canvasOutline, canvasPaint, type PaintShape } from "./canvasPaint";
import { canvasSvg, type Reveal } from "./canvasExport";

export type CanvasAttachment = { name: string; mime_type: string; data: string };
export type CanvasSendResult = "sent" | "refused" | "unknown";

type Shape = PaintShape & {
  id: string; x: number; y: number; z: string;
  asset_id?: string; natural_w?: number; natural_h?: number;
  reveal?: Reveal;
  prompt?: string; reference_asset_ids?: string[]; status?: "draft" | "pending" | "done" | "failed";
};
type Document = { canvas: { id: string; title: string; revision: number; shapes: Shape[]; decks: CanvasDeck[] } };
type AssetChunk = { mime_type: string; data: string; offset: number; next_offset: number; size: number };
type UploadResult = { next_offset: number; asset_id: string | null };
type AssetLimits = { chunk: number; uploadChunk: number; max: number; htmlMax: number; images: [string, string][] };
type CanvasAsset = { kind: "html" | "image"; id: string };
type Batch = { canvas_id: string; base_revision: number; ops: unknown[] };
type AnnotationTarget = { image: Shape; marks: Shape[]; bounds: [number, number, number, number]; size: [number, number] };

type Drag = { shape: Shape; x: number; y: number };
const MAX_INK_POINTS = 10_000; // Matches Core's per-stroke validation limit.

function CanvasHtmlFrame(props: { t: Translator; html: string; style: NonNullable<WebViewProps["style"]> }) {
  const origin = signal<string | null>(null);
  let mounted = true;
  let view: WebViewRef | undefined;
  cleanup(() => { mounted = false; });
  void host.call<string>("aleph.canvasFrameOrigin", null).then(value => {
    if (mounted && value) origin.set(value);
  }).catch(() => {});
  return <If when={origin()}>
    <WebView src={`${origin()}/v1/canvas-frame`} allowOrigin={origin() ?? undefined}
      incognito accessibilityLabel={props.t("chat.panel.canvas_html_frame")} style={props.style}
      ref={value => { view = value; }} onLoad={() => view?.postMessage(props.html)} />
  </If>;
}

function drawShape(cx: CanvasRenderingContext2D, shape: Shape, selected: boolean,
  outline: (shape: Shape, clean: string, width: number) => Path2D, image?: string) {
  const { x, y, w, h } = shape;
  const paint = canvasPaint(shape);
  const arrow = canvasArrow(shape);
  cx.save();
  cx.lineWidth = paint.width;
  cx.strokeStyle = paint.color;
  cx.fillStyle = paint.fill ?? paint.color;
  if (image) {
    cx.drawImage(image, x, y, w, h);
  } else {
    const clean = canvasOutline(shape, arrow);
    if (clean) {
      cx.save();
      cx.translate(x, y);
      if (paint.fill) cx.fill(new Path2D(clean));
      cx.setLineDash(paint.dash);
      cx.stroke(outline(shape, clean, paint.width));
      cx.setLineDash([]);
      for (const mark of arrow?.heads ?? []) {
        const path = new Path2D(mark.path);
        if (mark.fill) cx.fill(path);
        cx.stroke(path);
      }
      cx.restore();
    }
  }
  const label = canvasLabel(shape, arrow);
  if (label) {
    cx.fillStyle = label.color;
    cx.font = `${label.size}px sans-serif`;
    cx.textBaseline = "top";
    cx.textAlign = label.center ? "center" : "left";
    for (const [index, line] of label.lines.entries()) {
      cx.fillText(line, x + label.x, y + label.y + index * 18);
    }
  }
  if (selected) {
    cx.strokeStyle = "#386be1";
    cx.lineWidth = 2;
    cx.strokeRect(x - 3, y - 3, w + 6, h + 6);
  }
  cx.restore();
}

// Shape defaults are persisted content, just like a title entered by the user.
const DEFAULT_SHAPE_CONTENT = { frame: "Slide frame", note: "Note", text: "Text" };

export function CanvasEditor(props: {
  t: Translator;
  intent?: "canvas" | "design";
  setTitle?(read: () => string | undefined): void;
  readOnly?: boolean;
  designInstance?: string;
  designSelection?(read: () => { shape: string; revision: string } | null, clear: () => void): void;
  initial?: unknown;
  viewport?: Viewport | null;
  interact?(): void;
  capture?(fn: () => Viewport): void;
  canvasId: string;
  sdk: PanelSdk;
  canSend(): boolean;
  send(message: string, attachments: CanvasAttachment[]): Promise<CanvasSendResult>;
  composingNote?: boolean;
  reviewing?: boolean;
  compareDesigns?(): void;
  designDenied?(canvasId: string): void;
  close(): void;
}) {
  const design = props.intent === "design";
  const unconfirmed = signal<{ description: string; content: string } | null>(null);
  function describeDraft(ops: unknown[]) {
    return ops.map(op => {
      const { shape, id, op: action } = op as { shape?: Shape; id?: string; op: string };
      if (!shape) return `${action} ${id ?? ""}`;
      return `${shape.text ?? shape.title ?? shape.type} · ${shape.style?.color || "default"} · (${shape.x}, ${shape.y}) · ${shape.w} × ${shape.h}`;
    }).join("\n");
  }
  let drawingSurface: { focus(): void } | undefined;
  const focused = signal(false);
  const model = new CanvasModel();
  const exporting = signal(false);
  const outlines = new Map<string, { key: string; path: Path2D }>();
  function sketch(shape: Shape, clean: string, width: number) {
    return shape.style?.stroke === "sketch" ? model.sketchPath(clean, shape.id, width) ?? clean : clean;
  }
  function getOutline(shape: Shape, clean: string, width: number) {
    const key = `${shape.style?.stroke ?? ""}:${width}:${clean}`;
    const cached = outlines.get(shape.id);
    if (cached?.key === key) return cached.path;
    const path = new Path2D(sketch(shape, clean, width));
    if (outlines.size >= 1024) outlines.clear();
    outlines.set(shape.id, { key, path });
    return path;
  }
  const document = signal<Document | null>(null);
  props.setTitle?.(() => document()?.canvas.title);
  const assets = signal(new Map<string, string>());
  const failedAssets = signal(new Set<string>());
  const assetLimits = model.assetLimits() as AssetLimits;
  const uploading = signal(false);
  const generating = signal(false);
  const annotation = signal<{ image: string; marks: string[] } | null>(null);
  const generationDraft = signal<{ frame: string; text: string; revision?: number; submittedPrompt?: string } | null>(null);
  const references = signal<string[]>([]);
  const selection = signal<string | null>(null);
  const preview = signal<Shape | null>(null);
  const notice = messageSignal(props.t);
  const loaded = signal(false);
  const ready = () => loaded() && !props.readOnly;
  const saving = signal(false);
  const editingText = signal<{ id: string; type: Shape["type"]; text: string } | null>(null);
  const offset = signal({ x: 0, y: 0 });
  const presentation = signal<{ deck: string; index: number } | null>(null);
  const viewport = signal({ width: 400, height: 300 });
  let initial = props.initial;
  const instance = props.designInstance;
  const canvasId = props.canvasId;
  const workspaceGeneration = props.sdk.workspaceGeneration();
  // Reopening via Workbench rechecks both the session link and canvas access.
  const designDenied = signal(false);
  const saved = design && props.readOnly ? null : props.viewport;
  let pending: Batch | null = null;
  if (saved?.selection) {
    const state = JSON.parse(saved.selection);
    if (!design || state.instance === instance) {
      const revision = (initial as Document | undefined)?.canvas?.revision;
      if (!design || saved.base_revision === revision || saved.draft) selection.set(state.selection);
      offset.set(state.offset);
      presentation.set(state.presentation);
    }
  }
  if (saved?.draft) {
    const state = JSON.parse(saved.draft);
    if (!design || state.instance === instance) {
      pending = state.pending ?? null;
      unconfirmed.set(state.unconfirmed ?? null);
      editingText.set(state.text ?? null);
      generationDraft.set(state.generation);
    }
  }
  const stableDesign = () => !!instance && loaded() && !saving() && !uploading() && !generating() && !preview() &&
    !editingText() && !generationDraft() && !annotation() && !pending && !unconfirmed();
  const canCompare = () => design && !designDenied() && stableDesign() && !props.readOnly && !!props.compareDesigns && !props.composingNote;
  if (design) props.designSelection?.(() => {
    const canvas = document()?.canvas, shape = selection();
    if (!stableDesign() || !canvas || !shape?.trim() || canvas.shapes.filter(item => item.id === shape).length !== 1) return null;
    return { shape, revision: String(canvas.revision) };
  }, () => selection.set(null));
  props.capture?.(() => ({
    scroll: Math.round(offset().y), zoom: transform().scale, base_revision: document()?.canvas.revision ?? saved?.base_revision,
    selection: JSON.stringify({ instance, selection: selection(), offset: offset(), presentation: presentation() }),
    draft: editingText() !== null || generationDraft() || unconfirmed() || pending
      ? JSON.stringify({ instance, pending, unconfirmed: unconfirmed(), text: editingText(), generation: generationDraft() }) : undefined,
  }));
  const slides = () => {
    const ids = document()?.canvas.decks.find(deck => deck.id === presentation()?.deck)?.frame_ids ?? [];
    return playableDeckFrames(ids, document()?.canvas.shapes ?? []);
  };
  const slideIndex = () => Math.min(presentation()?.index ?? 0, Math.max(0, slides().length - 1));
  const slide = () => presentation() ? slides()[slideIndex()] : undefined;
  const transform = () => {
    const current = slide();
    return current ? presentationViewport(current, viewport()) : { ...offset(), scale: 1 };
  };
  const drawing = signal(false);
  let ink: InkPoint[] | null = null;
  let drag: Drag | null = null;
  function cancelGesture() {
    ink = null;
    drag = null;
    preview.set(null);
  }
  let mounted = true;
  let frame = { width: 400, height: 300 };
  const active = () => mounted && props.sdk.active() && (!design || (props.canvasId === canvasId &&
    props.designInstance === instance && props.sdk.workspaceGeneration() === workspaceGeneration));
  const params = () => ({ canvas_id: props.canvasId });
  const publish = () => {
    document.set(model.document() as Document | null);
    if (presentation() && !slides().length) presentation.set(null);
    void loadAssets();
  };
  const selected = () => document()?.canvas.shapes.find((shape) => shape.id === selection()) ?? null;
  function textTarget() {
    const shape = selected(), draft = editingText();
    return shape && draft && shape.id === draft.id && shape.type === draft.type && shape.text !== undefined ? shape : null;
  }
  function preserveText() {
    const draft = editingText();
    if (!draft) return;
    unconfirmed.set({ description: draft.text || "(empty text)", content: draft.text });
    editingText.set(null);
  }
  const annotationTarget = () => {
    const image = selected();
    return image?.type === "image" ? model.annotationTarget(image.id) as AnnotationTarget | null : null;
  };
  const chosenMarks = (image: string) => annotation()?.image === image ? annotation()?.marks ?? [] : [];
  const ordered = () => [...(document()?.canvas.shapes ?? [])].sort((left, right) => {
    if (left.z !== right.z) return left.z < right.z ? -1 : 1;
    return left.id < right.id ? -1 : Number(left.id !== right.id);
  });
  let loadingAssets = false;
  let refreshing = false;
  const wantedAssets = () => {
    const wanted = new Map<string, CanvasAsset>();
    for (const shape of document()?.canvas.shapes ?? []) {
      if ((shape.type === "image" || (platform.os === "web" && shape.type === "html")) && shape.asset_id) {
        wanted.set(`${shape.type}:${shape.asset_id}`, { kind: shape.type, id: shape.asset_id });
      }
    }
    return wanted;
  };

  async function readAsset(key: string, asset: CanvasAsset) {
    const parts: string[] = [];
    let mime = "";
    let size = 0;
    let offset = 0;
    do {
      if (!active() || !wantedAssets().has(key)) return;
      const part = await props.sdk.invoke("canvas.asset.read_chunk", {
        ...params(), asset_id: asset.id, offset,
      }) as AssetChunk;
      if (offset === 0) {
        mime = part.mime_type;
        size = part.size;
        const validMime = asset.kind === "html" ? mime === "text/html" : /^image\/[a-z0-9.+-]+$/.test(mime);
        const sizeLimit = asset.kind === "html" ? assetLimits.htmlMax : assetLimits.max;
        if (!validMime || !Number.isSafeInteger(size) || size <= 0 || size > sizeLimit) {
          throw new Error("Invalid Canvas asset metadata");
        }
      }
      const length = Math.min(assetLimits.chunk, size - offset);
      if (part.mime_type !== mime || part.size !== size || part.offset !== offset ||
          part.next_offset !== offset + length || typeof part.data !== "string" ||
          part.data.length !== 4 * Math.ceil(length / 3)) {
        throw new Error("Invalid Canvas asset chunk");
      }
      parts.push(part.data);
      offset = part.next_offset;
    } while (offset < size);
    const encoded = parts.join("");
    if (asset.kind === "image") return `data:${mime};base64,${encoded}`;
    const html = model.decodeHtml(encoded);
    if (typeof html !== "string") throw new Error("Invalid Canvas HTML encoding");
    return html;
  }

  async function loadAssets() {
    const wanted = wantedAssets();
    const current = assets();
    if ([...current.keys()].some((key) => !wanted.has(key))) {
      assets.set(new Map([...current].filter(([key]) => wanted.has(key))));
    }
    if (loadingAssets || !active()) return;
    loadingAssets = true;
    try {
      while (active()) {
        const entry = [...wantedAssets()].find(([key]) => !assets().has(key) && !failedAssets().has(key));
        if (!entry) break;
        const [key, asset] = entry;
        try {
          const source = await readAsset(key, asset);
          if (source && active() && wantedAssets().has(key)) assets.set(new Map(assets()).set(key, source));
        } catch {
          if (active() && wantedAssets().has(key)) failedAssets.set(new Set(failedAssets()).add(key));
        }
      }
    } finally {
      loadingAssets = false;
    }
  }

  function hideDesignAfterFailedRead(error: unknown) {
    if (!design) return;
    document.set(null);
    assets.set(new Map());
    if (error instanceof RpcError && (error.code === PERMISSION_DENIED || error.code === RESOURCE_NOT_FOUND)) {
      designDenied.set(true);
      props.designDenied?.(canvasId);
      selection.set(null);
      pending = null;
      unconfirmed.set(null);
      editingText.set(null);
      generationDraft.set(null);
      annotation.set(null);
      references.set([]);
      presentation.set(null);
    }
  }

  async function refresh(followChanges = false) {
    if (!active() || saving() || refreshing) return;
    refreshing = true;
    loaded.set(false);
    notice.set("");
    cancelGesture();
    try {
      for (let attempt = 0; attempt < 2; attempt += 1) {
        const reply = initial ?? await props.sdk.invoke("canvas.get", params());
        initial = undefined;
        if (!active()) return;
        if ((reply as Document)?.canvas?.id !== props.canvasId) throw new Error("Wrong canvas");
        const accepted = !design && (followChanges || attempt > 0)
          ? model.refreshDocument(reply)
          : model.open(reply);
        if (!accepted) throw new Error("Invalid canvas");
        if (!model.needsRefresh()) {
          failedAssets.set(new Set());
          publish();
          const confirmed = pending && model.designBatchVisible(pending);
          if (confirmed || (!pending && !unconfirmed())) reconcilePrompt(pending);
          if (pending) {
            if (confirmed) {
              pending = null;
              unconfirmed.set(null);
            } else {
              unconfirmed.set({ description: describeDraft(pending.ops), content: JSON.stringify(pending.ops) });
              notice.set({ key: "chat.panel.canvas_save_unconfirmed", args: undefined });
            }
          } else if (design && editingText() && !textTarget()) {
            preserveText();
            notice.set({ key: "chat.panel.canvas_text_changed", args: undefined });
          } else if (saved?.draft) {
            const revision = document()?.canvas.revision;
            const prompt = generationDraft();
            if ((editingText() !== null && saved.base_revision !== revision) ||
                (prompt && (prompt.revision ?? saved.base_revision) !== revision)) {
              notice.set({ key: "chat.panel.canvas_draft_changed", args: undefined });
            }
          }
          loaded.set(!unconfirmed());
          return;
        }
      }
      if (active()) notice.set({ key: "chat.panel.canvas_refresh_required", args: undefined });
    } catch (error) {
      if (active()) {
        hideDesignAfterFailedRead(error);
        notice.set({ key: "chat.panel.canvas_open_failed", args: undefined });
      }
    } finally {
      refreshing = false;
    }
  }

  async function submit(first: Batch): Promise<boolean> {
    saving.set(true);
    if (design) {
      pending = first;
      loaded.set(false);
    }
    let batch: Batch | null = first;
    let conflicts = 0;
    try {
      while (batch && active()) {
        const submitted: Batch = batch;
        try {
          if (props.readOnly) throw new Error("Design is read only");
          const reply = await props.sdk.invoke("canvas.apply", { ...batch, idempotency_key: newIdempotencyKey() }) as { revision?: number } | null;
          if (!active()) return false;
          if (typeof reply?.revision !== "number" || !Number.isSafeInteger(reply.revision) || reply.revision <= batch.base_revision || (design && reply.revision !== batch.base_revision + 1)) {
            throw new Error("Invalid canvas revision");
          }
          batch = model.acknowledged(reply.revision) as Batch | null;
          if (design) pending = batch;
          conflicts = 0;
        } catch (error) {
          if (design) {
            if (!active()) return false;
            unconfirmed.set({ description: describeDraft(first.ops), content: JSON.stringify(first.ops) });
            const conflict = error instanceof RpcError && model.revisionConflict(error.code);
            document.set(null);
            const fresh = await props.sdk.invoke("canvas.get", params()) as Document;
            if (!active()) return false;
            if (fresh?.canvas?.id !== props.canvasId || !model.open(fresh)) throw new Error("Cannot read design");
            publish();
            notice.set(conflict ? { key: "chat.panel.canvas_compare", args: undefined } : { key: "chat.panel.canvas_save_unconfirmed", args: undefined });
            return false;
          }
          if (!(error instanceof RpcError) || !model.revisionConflict(error.code) || conflicts >= 2) throw error;
          conflicts += 1;
          const fresh = await props.sdk.invoke("canvas.get", params());
          if (!active()) return false;
          batch = model.rebase(fresh) as Batch | null;
          if (!batch) throw new Error("Could not rebase canvas edits");
        }
        publish();
        if (design) reconcilePrompt(submitted);
      }
      if (design && active()) loaded.set(true);
      return active();
    } catch (error) {
      if (active()) {
        loaded.set(false);
        hideDesignAfterFailedRead(error);
        notice.set({ key: "chat.panel.canvas_reload_required", args: undefined });
      }
      return false;
    } finally {
      if (active()) {
        saving.set(false);
        if (loaded() && model.needsRefresh()) void refresh(true);
      }
    }
  }

  function dispatch(batch: unknown) {
    publish();
    if (batch) void submit(batch as Batch);
  }

  async function history(redo: boolean) {
    if (!active() || !ready()) return;
    if (design) {
      loaded.set(false);
      try {
        const fresh = await props.sdk.invoke("canvas.get", params()) as Document;
        if (!active()) return;
        if (fresh?.canvas?.id !== props.canvasId) throw new Error("Wrong canvas");
        if (!model.designHistoryCurrent(fresh)) {
          initial = fresh;
          await refresh();
          return;
        }
        loaded.set(true);
      } catch (error) {
        if (active()) {
          hideDesignAfterFailedRead(error);
          notice.set({ key: "chat.panel.canvas_check_failed", args: undefined });
        }
        return;
      }
    }
    dispatch(redo ? model.redo() : model.undo());
  }

  effect(() => {
    if (!design || props.reviewing || !focused() || !selected() || slide()) return;
    cleanup(keymap.bind({
      arrowleft: () => adjust(-1, 0), arrowright: () => adjust(1, 0),
      arrowup: () => adjust(0, -1), arrowdown: () => adjust(0, 1),
    }, { when: "notEditing", overFocused: true }));
  });

  function adjust(dx: number, dy: number, dw = 0, dh = 0) {
    props.interact?.();
    const shape = selected();
    if (design && shape && shape.type !== "html" && ready() && !slide()) {
      upsert({ ...shape, x: shape.x + dx, y: shape.y + dy, w: Math.max(1, shape.w + dw), h: Math.max(1, shape.h + dh) });
    }
  }

  function commit(...ops: unknown[]) {
    if (!active() || !ready()) return;
    dispatch(model.commit(ops));
  }

  function upsert(shape: Shape) {
    commit({ op: "upsert_shape", shape });
  }

  function add(kind: "geo" | "note" | "text" | "ai_image_frame" | "frame") {
    const z = model.nextZ();
    if (typeof z !== "string") return;
    const { x, y } = offset();
    const shape: Shape = {
      id: newIdempotencyKey(), type: kind, x: Math.max(0, frame.width / 2 - x - 75),
      y: Math.max(0, frame.height / 2 - y - 45), w: 150, h: 90, z,
    };
    if (kind === "geo") shape.form = "rect";
    else if (kind === "frame") { shape.title = DEFAULT_SHAPE_CONTENT.frame; shape.w = 480; shape.h = 270; }
    else if (kind === "ai_image_frame") {
      shape.prompt = "";
      shape.status = "draft";
    } else shape.text = kind === "note" ? DEFAULT_SHAPE_CONTENT.note : DEFAULT_SHAPE_CONTENT.text;
    if (design) drawingSurface?.focus();
    selection.set(shape.id);
    upsert(shape);
  }

  function reconcilePrompt(batch: Batch | null) {
    const draft = generationDraft();
    const canvas = document()?.canvas;
    if (!design || !draft || !canvas) return;
    if (batch && (canvas.id !== batch.canvas_id || canvas.revision !== batch.base_revision + 1 || draft.revision !== batch.base_revision)) return;
    if (!batch && (draft.revision ?? saved?.base_revision) !== canvas.revision) return;
    const frame = canvas.shapes.find(shape => shape.type === "ai_image_frame" && shape.id === draft.frame);
    if (!frame) return;
    const prompt = frame.prompt ?? "";
    if (draft.text === prompt || (batch && draft.submittedPrompt === prompt)) generationDraft.set(null);
  }

  function promptFor(frame: Shape) {
    const draft = generationDraft();
    return draft?.frame === frame.id ? draft.text : frame.prompt ?? "";
  }

  function toggleReference(assetId: string) {
    references.update(current => current.includes(assetId)
      ? current.filter(id => id !== assetId)
      : [...current, assetId]);
  }

  async function generate() {
    const frame = selected();
    if (frame?.type !== "ai_image_frame" || frame.status === "pending" ||
        !active() || !ready() || saving() || generating() || !props.canSend()) return;
    const submitted = generationDraft();
    const prompt = promptFor(frame).trim();
    if (!prompt) return;
    const attachments: CanvasAttachment[] = [];
    let bytes = 0;
    for (const assetId of references()) {
      const source = assets().get(`image:${assetId}`);
      const match = source?.match(/^data:(image\/[a-z0-9.+-]+);base64,(.+)$/);
      if (!match) {
        notice.set({ key: "chat.panel.canvas_reference_unavailable", args: undefined });
        return;
      }
      const [, mime, data] = match;
      bytes += Math.floor(data.replace(/=+$/, "").length * 3 / 4);
      attachments.push({ name: assetId, mime_type: mime, data });
    }
    if (attachments.length > MAX_ATTACHMENT_COUNT || bytes > MAX_ATTACHMENT_BYTES) {
      notice.set({ key: "chat.panel.canvas_reference_limit", args: undefined });
      return;
    }

    generating.set(true);
    notice.set("");
    try {
      const armed: Shape = { ...frame, prompt, status: "pending", reference_asset_ids: references() };
      const batch = model.commit([{ op: "upsert_shape", shape: armed }]) as Batch | null;
      if (!batch) return;
      // Only this draft carries the normalized value across a view switch. Edits replace it.
      if (design && submitted?.frame === frame.id) {
        generationDraft.set({ ...submitted, revision: batch.base_revision, submittedPrompt: prompt });
      }
      publish();
      if (!await submit(batch) || !active()) return;
      const message = model.generationMessage(frame.id);
      if (!message) return;
      const result = await props.send(message, attachments);
      if (!active()) return;
      if (result === "refused") {
        const latest = ordered().find(shape => shape.id === frame.id);
        if (latest?.status === "pending" && latest.prompt === prompt) upsert({ ...latest, status: "failed" });
        notice.set({ key: "chat.panel.canvas_request_refused", args: undefined });
      } else if (result === "unknown") {
        notice.set({ key: "chat.panel.canvas_request_unknown", args: undefined });
      }
    } finally {
      if (active()) generating.set(false);
    }
  }

  async function uploadImage(file: Pick<Blob, "size" | "slice">, mime: string) {
    const uploadId = newIdempotencyKey();
    const parts: string[] = [];
    let assetId: string | null = null;
    for (let offset = 0; offset < file.size; offset += assetLimits.uploadChunk) {
      const next = Math.min(offset + assetLimits.uploadChunk, file.size);
      const data = encodeBase64(new Uint8Array(await file.slice(offset, next).arrayBuffer()));
      if (!active()) return null;
      const result = await props.sdk.invoke("canvas.asset.put_chunk", {
        ...params(), upload_id: uploadId, mime_type: mime, size: file.size, offset, data,
        idempotency_key: newIdempotencyKey(),
      }) as UploadResult;
      if (result.next_offset !== next || Boolean(result.asset_id) !== (next === file.size)) {
        throw new Error("Invalid Canvas upload acknowledgement.");
      }
      parts.push(data);
      assetId = result.asset_id;
    }
    return active() && assetId ? { id: assetId, data: parts.join("") } : null;
  }

  async function exportSelection(format: "png" | "svg") {
    const shape = selected();
    if (!shape || !active() || !loaded() || saving() || exporting()) return;
    const revision = document()?.canvas.revision;
    const current = () => active() && loaded() && !saving() && document()?.canvas.revision === revision;
    const items = shape.type === "frame" ? ordered().filter((item) => item.x < shape.x + shape.w &&
      item.y < shape.y + shape.h && item.x + item.w > shape.x && item.y + item.h > shape.y) : [shape];
    const bounds = canvasExportBounds(shape);
    const image = (item: Shape) => item.type === "image" ? assets().get(`image:${item.asset_id}`) : undefined;
    exporting.set(true);
    notice.set("");
    try {
      if (items.some((item) => item.type === "image" && !image(item))) throw new MessageError(props.t, { key: "chat.panel.canvas_images_pending", args: undefined });
      if (items.some((item) => item.type === "html")) throw new MessageError(props.t, { key: "chat.panel.canvas_html_export", args: undefined });
      let content: string;
      if (format === "svg") {
        content = canvasSvg(bounds, items, sketch, image);
      } else {
        const scale = Math.min(2, 4096 / Math.max(bounds.w, bounds.h));
        const width = Math.max(1, Math.ceil(bounds.w * scale));
        const height = Math.max(1, Math.ceil(bounds.h * scale));
        const raster = new OffscreenCanvas(width, height);
        const context = raster.getContext("2d");
        context.fillStyle = "#ffffff";
        context.fillRect(0, 0, width, height);
        context.scale(scale, scale);
        context.translate(-bounds.x, -bounds.y);
        for (const item of items) drawShape(context, item, false, getOutline, image(item));
        const png = await raster.convertToBlob({ type: "image/png", scale: 1 });
        if (!png.size || png.size > 8 * 1024 * 1024) throw new MessageError(props.t, { key: "chat.panel.canvas_export_limit", args: undefined });
        content = encodeBase64(new Uint8Array(await png.arrayBuffer()));
      }
      if (!current()) return;
      const native = PanelModel.nativeExportAvailable();
      const saved = native ? await PanelModel.saveNativeCanvasExport(format, content)
        : (await host.call<{ ok?: boolean }>("aleph.saveCanvasExport", { format, content }))?.ok;
      if (current()) {
        if (!saved && !native) throw new MessageError(props.t, { key: "chat.panel.canvas_download_failed", args: undefined });
        if (saved) notice.set({ key: "chat.panel.canvas_exported", args: undefined });
      }
    } catch (error) {
      if (current()) notice.set(error instanceof MessageError ? error.ref : error instanceof Error ? error.message : { key: "chat.panel.canvas_export_failed", args: undefined });
    } finally {
      if (active()) exporting.set(false);
    }
  }

  async function regenerateImage() {
    const target = annotationTarget();
    if (!target || !active() || !ready() || saving() || uploading() || generating() || !props.canSend()) return;
    const { image, bounds: [x, y, w, h], size: [width, height] } = target;
    const revision = document()?.canvas.revision;
    const markIds = chosenMarks(image.id);
    const marks = target.marks.filter(mark => markIds.includes(mark.id));
    if (!marks.length || marks.length !== markIds.length) return;
    const source = assets().get(`image:${image.asset_id}`);
    const original = source?.match(/^data:(image\/[a-z0-9.+-]+);base64,(.+)$/);
    if (!source || !original) {
      notice.set({ key: "chat.panel.canvas_original_missing", args: undefined });
      return;
    }
    generating.set(true);
    notice.set("");
    try {
      const raster = new OffscreenCanvas(width, height);
      const context = raster.getContext("2d");
      context.scale(width / w, height / h);
      context.translate(-x, -y);
      drawShape(context, image, false, getOutline, source);
      for (const mark of marks) drawShape(context, mark, false, getOutline);
      const png = await raster.convertToBlob({ type: "image/png", scale: 1 });
      if (!active()) return;
      const originalBytes = Math.floor(original[2].replace(/=+$/, "").length * 3 / 4);
      if (!png.size || png.size > assetLimits.max || originalBytes + png.size > MAX_ATTACHMENT_BYTES) {
        throw new MessageError(props.t, { key: "chat.panel.canvas_annotation_limit", args: undefined });
      }
      const current = () => ready() && !saving() && document()?.canvas.revision === revision && props.canSend();
      if (!current()) throw new MessageError(props.t, { key: "chat.panel.canvas_annotations_changed", args: undefined });
      const annotated = await uploadImage(png, "image/png");
      if (!annotated || !active()) return;
      if (!current()) throw new MessageError(props.t, { key: "chat.panel.canvas_annotations_changed", args: undefined });
      const message = model.annotationMessage(image.id, annotated.id);
      if (!message) return;
      const result = await props.send(message, [
        { name: image.asset_id ?? "original", mime_type: original[1], data: original[2] },
        { name: `annotated-${annotated.id}.png`, mime_type: "image/png", data: annotated.data },
      ]);
      if (!active()) return;
      if (result === "sent") annotation.set(null);
      else if (result === "refused") notice.set({ key: "chat.panel.canvas_annotation_refused", args: undefined });
      else notice.set({ key: "chat.panel.canvas_annotation_unknown", args: undefined });
    } catch (failure) {
      if (active()) notice.set(failure instanceof MessageError ? failure.ref : (failure as Error).message);
    } finally {
      if (active()) generating.set(false);
    }
  }

  async function addImage() {
    if (!ready() || uploading() || generating() || !active()) return;
    uploading.set(true);
    notice.set("");
    try {
      const extensions = assetLimits.images.flatMap(([mime, extension]) => mime === "image/jpeg" ? [extension, "jpeg"] : [extension]);
      const [picked] = await Picker.pickFiles({ filters: [{ name: props.t("chat.panel.canvas_images"), extensions }], maxSize: assetLimits.max });
      if (!active() || !picked) return;
      const { file } = picked;
      if (!file) throw new MessageError(props.t, { key: "chat.panel.canvas_file_limit", args: undefined });
      const extension = file.name.split(".").at(-1)?.toLowerCase().replace(/^jpeg$/, "jpg");
      const mime = assetLimits.images.find(([mime, suffix]) => mime === file.type || (!file.type && suffix === extension))?.[0];
      if (!mime || file.size <= 0 || file.size > assetLimits.max) throw new MessageError(props.t, { key: "chat.panel.canvas_unsupported", args: undefined });
      const uploaded = await uploadImage(file, mime);
      if (!uploaded) return;
      const source = `data:${mime};base64,${uploaded.data}`;
      const assetId = uploaded.id;
      const { width, height } = await Image.getSize(source);
      if (!active() || !ready()) return;
      if (!(width > 0 && height > 0 && Number.isFinite(width) && Number.isFinite(height))) {
        throw new MessageError(props.t, { key: "chat.panel.canvas_dimensions", args: undefined });
      }
      const z = model.nextZ();
      if (typeof z !== "string") return;
      const scale = Math.min(1, 320 / Math.max(width, height));
      const w = Math.max(1, width * scale);
      const h = Math.max(1, height * scale);
      const { x, y } = offset();
      const shape: Shape = {
        id: newIdempotencyKey(), type: "image", asset_id: assetId, natural_w: width, natural_h: height,
        x: Math.max(0, (frame.width - w) / 2 - x), y: Math.max(0, (frame.height - h) / 2 - y), w, h, z,
      };
      assets.set(new Map(assets()).set(`image:${assetId}`, source));
      selection.set(shape.id);
      upsert(shape);
    } catch (failure) {
      if (active()) notice.set(failure instanceof MessageError ? failure.ref : (failure as Error).message);
    } finally {
      if (active()) uploading.set(false);
    }
  }

  function grant(event: GestureResponderEvent) {
    if (!loaded() || slide()) return;
    const { x, y } = offset();
    const localX = event.locationX - x;
    const localY = event.locationY - y;
    editingText.set(null);
    if (drawing()) {
      ink = [[localX, localY, 0.5]];
      selection.set(null);
      return;
    }
    const shape = ordered().reverse().find((shape) => localX >= shape.x && localX <= shape.x + shape.w
      && localY >= shape.y && localY <= shape.y + shape.h);
    if (design && shape?.type === "html") {
      selection.set(null);
      notice.set({ key: "chat.panel.canvas_html_preview", args: undefined });
      return;
    }
    if (design && shape) drawingSurface?.focus();
    selection.set(shape?.id ?? null);
    // Toolbars can change the canvas origin while the pointer stays still.
    drag = ready() && shape ? { shape, x: event.pageX, y: event.pageY } : null;
  }

  function move(event: GestureResponderEvent) {
    const { x, y } = offset();
    const localX = event.locationX - x;
    const localY = event.locationY - y;
    if (ink) {
      if (ink.length >= MAX_INK_POINTS) return;
      const [lastX, lastY] = ink[ink.length - 1];
      if (localX === lastX && localY === lastY) return;
      ink.push([localX, localY, 0.5]);
      const geometry = inkGeometry(ink);
      if (geometry) preview.set({ id: "ink-preview", type: "ink", z: "a1", ...geometry });
    } else if (drag) {
      preview.set({ ...drag.shape, x: drag.shape.x + (event.pageX - drag.x), y: drag.shape.y + (event.pageY - drag.y) });
    }
  }

  function release() {
    const shape = preview();
    const moving = drag;
    const drawingInk = ink !== null;
    cancelGesture();
    if (!shape || !ready()) return;
    if (drawingInk) {
      const z = model.nextZ();
      if (typeof z === "string") upsert({ ...shape, id: newIdempotencyKey(), z });
    } else if (moving && (shape.x !== moving.shape.x || shape.y !== moving.shape.y)) {
      upsert(shape);
    }
  }

  const stopUpdates = props.sdk.on("canvas.updated", ({ topic, data }) => {
    if (!active() || topic !== "canvas.updated") return;
    if (model.observe(props.canvasId, data, ready() && !design)) {
      cancelGesture();
      editingText.set(null);
      publish();
    }
    if ((loaded() || pending) && model.needsRefresh()) {
      if (design) preserveText();
      void refresh(true);
    }
  });
  cleanup(() => { mounted = false; stopUpdates(); });
  void refresh();
  return (
    <If when={!props.reviewing}>
    <View class="flex-1 min-w-0 min-h-0 gap-2 p-4">
      <If when={!slide()}>
      <If when={design}>
        <Text>{props.readOnly ? props.t("chat.panel.canvas_read_only", { revision: String(document()?.canvas.revision ?? "…") }) : props.t("chat.panel.canvas_editing", { revision: String(document()?.canvas.revision ?? "…") })}</Text>
        <If when={unconfirmed()}>{draft => <View class="gap-1">
          <Text>{props.t("chat.panel.canvas_draft", { description: String(draft().description.slice(0, 300)) })}</Text>
          <PanelAction label={props.t("chat.panel.sheet_editor_copy_draft")} onPress={() => void Clipboard.writeText(draft().content)} />
          <PanelAction disabled={saving()} label={props.t("chat.panel.canvas_discard")} onPress={() => { pending = null; unconfirmed.set(null); void refresh(); }} />
        </View>}</If>
        <If when={selected() && selected()?.type !== "html"}>
          <View class="flex-row flex-wrap items-center gap-1">
            <Text>{selected()?.text ?? selected()?.title ?? selected()?.type}</Text>
            <Each of={["Blue", "Red", "Green"]}>{color => <PanelAction disabled={!ready()} label={color() === "Blue" ? props.t("chat.panel.canvas_blue") : color() === "Red" ? props.t("chat.panel.canvas_red") : props.t("chat.panel.canvas_green")} onPress={() => {
              const shape = selected();
              if (shape) upsert({ ...shape, style: { ...shape.style, color: color().toLowerCase() } });
            }} />}</Each>
            <PanelAction disabled={!ready()} label={props.t("chat.panel.canvas_wider")} onPress={() => adjust(0, 0, 8)} />
            <PanelAction disabled={!ready()} label={props.t("chat.panel.canvas_narrower")} onPress={() => adjust(0, 0, -8)} />
            <PanelAction disabled={!ready()} label={props.t("chat.panel.canvas_taller")} onPress={() => adjust(0, 0, 0, 8)} />
            <PanelAction disabled={!ready()} label={props.t("chat.panel.canvas_shorter")} onPress={() => adjust(0, 0, 0, -8)} />
          </View>
        </If>
      </If>
      <View class="flex-row flex-wrap items-center gap-2">
        <If when={!props.setTitle}><Text class="text-lg font-semibold">{document()?.canvas.title ?? props.t("chat.panel.canvas_canvas")}</Text></If>
        <If when={design && instance && !designDenied() && props.compareDesigns}>
          <PanelAction disabled={!canCompare()} label={props.t("chat.panel.review_compare")} onPress={() => { if (canCompare()) props.compareDesigns?.(); }} />
        </If>
        <PanelAction disabled={props.composingNote} onPress={props.close} label={props.t("chat.panel.canvas_back")} />
        <PanelAction disabled={saving()} onPress={() => void refresh()} label={props.t("chat.panel.canvas_reload")} />
        <PanelAction disabled={!ready()} onPress={() => add("geo")} label={props.t("chat.panel.canvas_rectangle")} />
        <PanelAction disabled={!ready()} onPress={() => add("note")} label={props.t("chat.panel.canvas_add_note")} />
        <PanelAction disabled={!ready()} onPress={() => add("text")} label={props.t("chat.panel.canvas_add_text")} />
        <PanelAction disabled={!ready()} onPress={() => add("frame")} label={props.t("chat.panel.canvas_add_frame")} />
        <PanelAction disabled={!ready()} selected={drawing()} onPress={() => {
          cancelGesture();
          drawing.set(!drawing());
        }} label={drawing() ? props.t("chat.panel.canvas_select") : props.t("chat.panel.canvas_ink")} />
        <PanelAction disabled={!ready()} onPress={() => add("ai_image_frame")} label={props.t("chat.panel.canvas_add_image_frame")} />
        <PanelAction disabled={!ready() || uploading()} onPress={() => void addImage()} label={uploading() ? props.t("chat.panel.canvas_uploading") : props.t("chat.panel.canvas_add_image")} />
        <PanelAction disabled={!ready()} onPress={() => void history(false)} label={props.t("chat.panel.sheet_editor_undo")} />
        <PanelAction disabled={!ready()} onPress={() => void history(true)} label={props.t("chat.panel.sheet_editor_redo")} />
        <PanelAction disabled={!ready() || !selected()} onPress={() => {
          const shape = selected();
          if (!shape) return;
          commit({ op: "delete_shape", id: shape.id });
          selection.set(null);
          editingText.set(null);
        }} label={props.t("chat.panel.canvas_delete_shape")} />
        <PanelAction disabled={!ready() || selected()?.text === undefined} onPress={() => {
          const shape = selected();
          if (shape?.text !== undefined) editingText.set({ id: shape.id, type: shape.type, text: shape.text });
        }} label={props.t("chat.panel.canvas_edit_text")} />
        <If when={selected()?.type === "geo" || selected()?.type === "path" || selected()?.type === "note"}>
          <PanelAction disabled={!ready() || saving()} selected={selected()?.style?.stroke === "sketch"} onPress={() => {
            const shape = selected();
            if (!shape) return;
            const stroke = shape.style?.stroke === "sketch" ? "solid" : "sketch";
            upsert({ ...shape, style: { ...shape.style, stroke } });
          }} label={props.t("chat.panel.canvas_sketch")} />
        </If>
        <PanelAction disabled={!loaded() || !selected() || exporting()} onPress={() => void exportSelection("png")} label={props.t("chat.panel.canvas_export_png")} />
        <PanelAction disabled={!loaded() || !selected() || exporting()} onPress={() => void exportSelection("svg")} label={props.t("chat.panel.canvas_export_svg")} />
      </View>
      <CanvasDecks t={props.t} decks={() => document()?.canvas.decks ?? []}
        frames={() => ordered().filter(shape => shape.type === "frame")}
        ready={() => ready() && !saving()} commit={op => commit(op)}
        present={deck => { cancelGesture(); presentation.set({ deck, index: 0 }); }} />
      <If when={notice()}><Text>{notice()}</Text></If>
      <If when={platform.os !== "web" && ordered().some((shape) => shape.type === "html" && shape.asset_id)}>
        <BrowserPanelButton t={props.t} sdk={props.sdk} path={`/canvas/${props.canvasId}`} label={props.t("chat.panel.canvas_open_html")} />
      </If>
      <If when={selected()?.type === "image" && selected()?.asset_id}>
        <PanelAction disabled={generating()} onPress={() => {
          const asset = selected()?.asset_id;
          if (asset) toggleReference(asset);
        }} label={references().includes(selected()?.asset_id ?? "") ? props.t("chat.panel.canvas_remove_reference") : props.t("chat.panel.canvas_use_reference")} />
      </If>
      <If when={annotationTarget()}>{(target) =>
        <If when={target().marks.length > 0}>
          <View class="flex-row flex-wrap items-center gap-2">
            <Each of={target().marks} key={mark => mark.id}>{(item, index) =>
              <PanelAction disabled={generating()} onPress={() => {
                const image = target().image.id;
                const id = item().id;
                const marks = chosenMarks(image);
                const next = marks.includes(id) ? marks.filter(mark => mark !== id) : [...marks, id];
                annotation.set(next.length ? { image, marks: next } : null);
              }}><Text>{chosenMarks(target().image.id).includes(item().id) ? props.t("chat.panel.canvas_remove_mark") : props.t("chat.panel.canvas_use_mark")} {item().text || item().title || `${item().type} ${index() + 1}`}</Text></PanelAction>
            }</Each>
            <PanelAction disabled={!ready() || saving() || uploading() || generating() || !props.canSend() || !chosenMarks(target().image.id).length}
              onPress={() => void regenerateImage()} label={props.t("chat.panel.canvas_regenerate")} />
          </View>
        </If>
      }</If>
      <If when={selected()?.type === "ai_image_frame" ? selected() : null}>{(frame) =>
        <View class="flex-row flex-wrap items-center gap-2">
          <PanelInput accessibilityLabel={props.t("chat.panel.canvas_prompt")} value={promptFor(frame())}
            onChange={({ value }) => {
              props.interact?.();
              const id = frame().id;
              const draft = generationDraft();
              // Adding a frame can advance the canvas after the workspace opened.
              const revision = pending?.base_revision ?? (draft?.frame === id ? draft.revision : document()?.canvas.revision);
              generationDraft.set(design && !pending && !unconfirmed() && value === (frame().prompt ?? "") ? null : { frame: id, text: value, revision });
            }} />
          <Text>{props.t("chat.panel.canvas_references", { count: references().length })}</Text>
          <PanelAction disabled={!references().length || generating()} onPress={() => references.set([])} label={props.t("chat.panel.canvas_clear_references")} />
          <PanelAction disabled={!ready() || saving() || generating() || frame().status === "pending" || !promptFor(frame()).trim() || !props.canSend()}
            onPress={() => void generate()} label={props.t("chat.panel.canvas_generate")} />
          <If when={frame().status === "pending"}><Text>{props.t("chat.panel.canvas_waiting")}</Text></If>
        </View>
      }</If>
      <If when={editingText()}>{draft =>
        <View class="flex-row items-center gap-2">
          <PanelInput accessibilityLabel={props.t("chat.panel.canvas_shape_text")} value={draft().text} onChange={({ value }) => { props.interact?.(); editingText.set({ ...draft(), text: value }); }} />
          <PanelAction disabled={!ready() || !textTarget() || saving()} onPress={() => {
            const shape = textTarget();
            if (!shape || !ready() || saving()) return;
            upsert({ ...shape, text: draft().text });
            editingText.set(null);
          }} label={props.t("chat.panel.canvas_save_text")} />
          <PanelAction onPress={() => editingText.set(null)} label={props.t("common.cancel")} />
        </View>}
      </If>
      </If>
      <If when={slide()}>{current => <View class="flex-row flex-wrap items-center gap-2">
        <Text>{props.t("chat.panel.canvas_slide", { index: String(slideIndex() + 1), total: String(slides().length), title: String(current().title || current().id) })}</Text>
        <PanelAction disabled={slideIndex() === 0} onPress={() => { props.interact?.(); presentation.set({ ...presentation()!, index: slideIndex() - 1 }); }} label={props.t("chat.panel.canvas_previous")} />
        <PanelAction disabled={slideIndex() >= slides().length - 1} onPress={() => { props.interact?.(); presentation.set({ ...presentation()!, index: slideIndex() + 1 }); }} label={props.t("chat.panel.canvas_next")} />
        <PanelAction onPress={() => presentation.set(null)} label={props.t("chat.panel.canvas_exit")} />
      </View>}</If>
      <View class="flex-1 min-h-0 overflow-hidden" focusable={design} ref={view => { drawingSurface = view; }}
        onFocus={() => { props.interact?.(); focused.set(true); }} onBlur={() => focused.set(false)} onLayout={({ bounds }) => viewport.set(bounds.size)}>
      <Canvas class="flex-1 min-h-0 rounded-md" accessibilityLabel={props.t("chat.panel.canvas_drawing")}
        onStartShouldSetResponder={() => loaded() && !slide()}
        onResponderGrant={event => { props.interact?.(); grant(event); }}
        onResponderMove={move}
        onResponderRelease={release}
        onResponderTerminate={cancelGesture}
        onWheel={(event) => { props.interact?.(); if (!slide()) offset.set({ x: offset().x - event.delta.x, y: offset().y - event.delta.y }); }}
        draw={(cx, size) => {
          frame = size;
          cx.fillStyle = "#f5f7fb";
          cx.fillRect(0, 0, size.width, size.height);
          const { x, y, scale } = transform();
          cx.translate(x, y);
          cx.scale(scale, scale);
          const current = slide();
          if (current) {
            cx.beginPath();
            cx.rect(current.x, current.y, current.w, current.h);
            cx.clip();
          }
          const moving = preview();
          const sources = assets();
          for (const shape of ordered()) {
            drawShape(cx, moving?.id === shape.id ? moving : shape, selection() === shape.id, getOutline,
              shape.type === "image" && shape.asset_id ? sources.get(`image:${shape.asset_id}`) : undefined);
          }
          if (ink && moving) drawShape(cx, moving, false, getOutline);
        }}
      />
      <Each of={platform.os === "web" ? ordered().filter((shape) => shape.type === "html" && shape.asset_id) : []}
        key={(shape) => `${shape.id}:${shape.asset_id}`}>
        {(shape) => {
          const key = () => `html:${shape().asset_id}`;
          const geometry = () => {
            const moving = preview();
            return moving?.id === shape().id ? moving : shape();
          };
          const clip = () => presentationClip(slide(), geometry(), transform().scale);
          return <If when={assets().has(key()) && clip() !== null}>
            <CanvasHtmlFrame t={props.t} html={assets().get(key()) ?? ""}
              style={{ position: "absolute", left: transform().x + geometry().x * transform().scale, top: transform().y + geometry().y * transform().scale,
                width: geometry().w * transform().scale, height: geometry().h * transform().scale,
                clipPath: clip() ?? "none",
                pointerEvents: !slide() && selection() === shape().id && !preview() ? "auto" : "none" }} />
          </If>;
        }}
      </Each>
      </View>
    </View>
    </If>
  );
}
