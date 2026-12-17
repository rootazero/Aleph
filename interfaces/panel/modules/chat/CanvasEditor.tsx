import { Canvas, cleanup, host, Image, OffscreenCanvas, Path2D, Picker, platform, signal, Text, View, WebView, type CanvasRenderingContext2D, type GestureResponderEvent, type WebViewProps, type WebViewRef } from "nsh";
import { PanelAction, PanelInput } from "../../ui";
import type { Viewport } from "./Workbench";
import { CanvasModel, PanelModel } from "aleph/panel";
import { BrowserPanelButton } from "../../shell/BrowserPanelButton";
import { RpcError, type PanelSdk } from "../../shell/sdk";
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

function CanvasHtmlFrame(props: { html: string; style: NonNullable<WebViewProps["style"]> }) {
  const origin = signal<string | null>(null);
  let mounted = true;
  let view: WebViewRef | undefined;
  cleanup(() => { mounted = false; });
  void host.call<string>("aleph.canvasFrameOrigin", null).then(value => {
    if (mounted && value) origin.set(value);
  }).catch(() => {});
  return <If when={origin()}>
    <WebView src={`${origin()}/v1/canvas-frame`} allowOrigin={origin() ?? undefined}
      incognito accessibilityLabel="Canvas HTML frame" style={props.style}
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

export function CanvasEditor(props: {
  initial?: unknown;
  viewport?: Viewport | null;
  capture?(fn: () => Viewport): void;
  canvasId: string;
  sdk: PanelSdk;
  canSend(): boolean;
  send(message: string, attachments: CanvasAttachment[]): Promise<CanvasSendResult>;
  close(): void;
}) {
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
  const assets = signal(new Map<string, string>());
  const failedAssets = signal(new Set<string>());
  const assetLimits = model.assetLimits() as AssetLimits;
  const uploading = signal(false);
  const generating = signal(false);
  const annotation = signal<{ image: string; marks: string[] } | null>(null);
  const generationDraft = signal<{ frame: string; text: string } | null>(null);
  const references = signal<string[]>([]);
  const selection = signal<string | null>(null);
  const preview = signal<Shape | null>(null);
  const notice = signal<string | null>(null);
  const ready = signal(false);
  const saving = signal(false);
  const editingText = signal<string | null>(null);
  const offset = signal({ x: 0, y: 0 });
  const presentation = signal<{ deck: string; index: number } | null>(null);
  const viewport = signal({ width: 400, height: 300 });
  let initial = props.initial;
  const saved = props.viewport;
  if (saved?.selection) {
    const state = JSON.parse(saved.selection);
    selection.set(state.selection);
    offset.set(state.offset);
    presentation.set(state.presentation);
  }
  if (saved?.draft) {
    const state = JSON.parse(saved.draft);
    editingText.set(state.text);
    generationDraft.set(state.generation);
  }
  props.capture?.(() => ({
    scroll: Math.round(offset().y), zoom: transform().scale,
    selection: JSON.stringify({ selection: selection(), offset: offset(), presentation: presentation() }),
    draft: editingText() !== null || generationDraft() ? JSON.stringify({ text: editingText(), generation: generationDraft() }) : undefined,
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
  const active = () => mounted && props.sdk.active();
  const params = () => ({ canvas_id: props.canvasId });
  const publish = () => {
    document.set(model.document() as Document | null);
    if (presentation() && !slides().length) presentation.set(null);
    void loadAssets();
  };
  const selected = () => document()?.canvas.shapes.find((shape) => shape.id === selection()) ?? null;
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

  async function refresh(followChanges = false) {
    if (!active() || saving() || refreshing) return;
    refreshing = true;
    ready.set(false);
    notice.set(null);
    cancelGesture();
    try {
      for (let attempt = 0; attempt < 2; attempt += 1) {
        const reply = initial ?? await props.sdk.invoke("canvas.get", params());
        initial = undefined;
        if (!active()) return;
        const accepted = followChanges || attempt > 0
          ? model.refreshDocument(reply)
          : model.open(reply);
        if (!accepted) throw new Error("Invalid canvas");
        if (!model.needsRefresh()) {
          failedAssets.set(new Set());
          publish();
          ready.set(true);
          if (saved?.draft && saved.base_revision !== document()?.canvas.revision) {
            notice.set("The canvas changed. Review your draft before applying it.");
          }
          return;
        }
      }
      if (active()) notice.set("Canvas changes are still arriving. Reload to continue editing.");
    } catch {
      if (active()) notice.set("Could not open this canvas.");
    } finally {
      refreshing = false;
    }
  }

  async function submit(first: Batch): Promise<boolean> {
    saving.set(true);
    let batch: Batch | null = first;
    let conflicts = 0;
    try {
      while (batch && active()) {
        try {
          const reply = await props.sdk.invoke("canvas.apply", { ...batch, idempotency_key: newIdempotencyKey() }) as { revision?: number } | null;
          if (!active()) return false;
          if (typeof reply?.revision !== "number" || !Number.isSafeInteger(reply.revision) || reply.revision <= batch.base_revision) {
            throw new Error("Invalid canvas revision");
          }
          batch = model.acknowledged(reply.revision) as Batch | null;
          conflicts = 0;
        } catch (error) {
          if (!(error instanceof RpcError) || !model.revisionConflict(error.code) || conflicts >= 2) throw error;
          conflicts += 1;
          const fresh = await props.sdk.invoke("canvas.get", params());
          if (!active()) return false;
          batch = model.rebase(fresh) as Batch | null;
          if (!batch) throw new Error("Could not rebase canvas edits");
        }
        publish();
      }
      return active();
    } catch {
      if (active()) {
        ready.set(false);
        notice.set("The change could not be confirmed. Reload this canvas before editing again.");
      }
      return false;
    } finally {
      if (active()) {
        saving.set(false);
        if (ready() && model.needsRefresh()) void refresh(true);
      }
    }
  }

  function dispatch(batch: unknown) {
    publish();
    if (batch) void submit(batch as Batch);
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
    else if (kind === "frame") { shape.title = "Slide frame"; shape.w = 480; shape.h = 270; }
    else if (kind === "ai_image_frame") {
      shape.prompt = "";
      shape.status = "draft";
    } else shape.text = kind === "note" ? "Note" : "Text";
    selection.set(shape.id);
    upsert(shape);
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
    const prompt = promptFor(frame).trim();
    if (!prompt) return;
    const attachments: CanvasAttachment[] = [];
    let bytes = 0;
    for (const assetId of references()) {
      const source = assets().get(`image:${assetId}`);
      const match = source?.match(/^data:(image\/[a-z0-9.+-]+);base64,(.+)$/);
      if (!match) {
        notice.set("A reference image is unavailable. Select a loaded image before generating.");
        return;
      }
      const [, mime, data] = match;
      bytes += Math.floor(data.replace(/=+$/, "").length * 3 / 4);
      attachments.push({ name: assetId, mime_type: mime, data });
    }
    if (attachments.length > MAX_ATTACHMENT_COUNT || bytes > MAX_ATTACHMENT_BYTES) {
      notice.set("Reference images exceed the Chat attachment limit.");
      return;
    }

    generating.set(true);
    notice.set(null);
    try {
      const armed: Shape = { ...frame, prompt, status: "pending", reference_asset_ids: references() };
      const batch = model.commit([{ op: "upsert_shape", shape: armed }]) as Batch | null;
      if (!batch) return;
      publish();
      if (!await submit(batch) || !active()) return;
      const message = model.generationMessage(frame.id);
      if (!message) return;
      const result = await props.send(message, attachments);
      if (!active()) return;
      if (result === "refused") {
        const latest = ordered().find(shape => shape.id === frame.id);
        if (latest?.status === "pending" && latest.prompt === prompt) upsert({ ...latest, status: "failed" });
        notice.set("The conversation did not accept the generation request.");
      } else if (result === "unknown") {
        notice.set("Check the conversation for the request before generating again.");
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
    if (!shape || !active() || !ready() || saving() || exporting()) return;
    const revision = document()?.canvas.revision;
    const current = () => active() && ready() && !saving() && document()?.canvas.revision === revision;
    const items = shape.type === "frame" ? ordered().filter((item) => item.x < shape.x + shape.w &&
      item.y < shape.y + shape.h && item.x + item.w > shape.x && item.y + item.h > shape.y) : [shape];
    const bounds = canvasExportBounds(shape);
    const image = (item: Shape) => item.type === "image" ? assets().get(`image:${item.asset_id}`) : undefined;
    exporting.set(true);
    notice.set(null);
    try {
      if (items.some((item) => item.type === "image" && !image(item))) throw new Error("Wait for the Canvas images to load.");
      if (items.some((item) => item.type === "html")) throw new Error("Open HTML frames in the browser to export their content.");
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
        if (!png.size || png.size > 8 * 1024 * 1024) throw new Error("Canvas export is too large.");
        content = encodeBase64(new Uint8Array(await png.arrayBuffer()));
      }
      if (!current()) return;
      const native = PanelModel.nativeExportAvailable();
      const saved = native ? await PanelModel.saveNativeCanvasExport(format, content)
        : (await host.call<{ ok?: boolean }>("aleph.saveCanvasExport", { format, content }))?.ok;
      if (current()) {
        if (!saved && !native) throw new Error("Could not download the Canvas selection.");
        if (saved) notice.set("Canvas selection exported.");
      }
    } catch (error) {
      if (current()) notice.set(error instanceof Error ? error.message : "Could not export the Canvas selection.");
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
      notice.set("The original image is unavailable.");
      return;
    }
    generating.set(true);
    notice.set(null);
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
        throw new Error("The original and annotated images exceed the Chat attachment limit.");
      }
      const current = () => ready() && !saving() && document()?.canvas.revision === revision && props.canSend();
      if (!current()) throw new Error("The canvas or conversation changed. Review the annotations and try again.");
      const annotated = await uploadImage(png, "image/png");
      if (!annotated || !active()) return;
      if (!current()) throw new Error("The canvas or conversation changed. Review the annotations and try again.");
      const message = model.annotationMessage(image.id, annotated.id);
      if (!message) return;
      const result = await props.send(message, [
        { name: image.asset_id ?? "original", mime_type: original[1], data: original[2] },
        { name: `annotated-${annotated.id}.png`, mime_type: "image/png", data: annotated.data },
      ]);
      if (!active()) return;
      if (result === "sent") annotation.set(null);
      else if (result === "refused") notice.set("The conversation did not accept the annotation request.");
      else notice.set("Check the conversation for the annotation request before sending it again.");
    } catch (failure) {
      if (active()) notice.set((failure as Error).message);
    } finally {
      if (active()) generating.set(false);
    }
  }

  async function addImage() {
    if (!ready() || uploading() || generating() || !active()) return;
    uploading.set(true);
    notice.set(null);
    try {
      const extensions = assetLimits.images.flatMap(([mime, extension]) => mime === "image/jpeg" ? [extension, "jpeg"] : [extension]);
      const [picked] = await Picker.pickFiles({ filters: [{ name: "Images", extensions }], maxSize: assetLimits.max });
      if (!active() || !picked) return;
      const { file } = picked;
      if (!file) throw new Error("The selected image could not be read or exceeds the Canvas limit.");
      const extension = file.name.split(".").at(-1)?.toLowerCase().replace(/^jpeg$/, "jpg");
      const mime = assetLimits.images.find(([mime, suffix]) => mime === file.type || (!file.type && suffix === extension))?.[0];
      if (!mime || file.size <= 0 || file.size > assetLimits.max) throw new Error("Unsupported Canvas image.");
      const uploaded = await uploadImage(file, mime);
      if (!uploaded) return;
      const source = `data:${mime};base64,${uploaded.data}`;
      const assetId = uploaded.id;
      const { width, height } = await Image.getSize(source);
      if (!active() || !ready()) return;
      if (!(width > 0 && height > 0 && Number.isFinite(width) && Number.isFinite(height))) {
        throw new Error("Invalid Canvas image dimensions.");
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
      if (active()) notice.set((failure as Error).message);
    } finally {
      if (active()) uploading.set(false);
    }
  }

  function grant(event: GestureResponderEvent) {
    if (!ready() || slide()) return;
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
    selection.set(shape?.id ?? null);
    drag = shape ? { shape, x: localX, y: localY } : null;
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
      preview.set({ ...drag.shape, x: drag.shape.x + localX - drag.x, y: drag.shape.y + localY - drag.y });
    }
  }

  function release() {
    const shape = preview();
    const moving = drag;
    const drawingInk = ink !== null;
    cancelGesture();
    if (!shape) return;
    if (drawingInk) {
      const z = model.nextZ();
      if (typeof z === "string") upsert({ ...shape, id: newIdempotencyKey(), z });
    } else if (moving && (shape.x !== moving.shape.x || shape.y !== moving.shape.y)) {
      upsert(shape);
    }
  }

  const stopUpdates = props.sdk.on("canvas.updated", ({ topic, data }) => {
    if (!active() || topic !== "canvas.updated") return;
    if (model.observe(props.canvasId, data, ready())) {
      cancelGesture();
      editingText.set(null);
      publish();
    }
    if (ready() && model.needsRefresh()) void refresh(true);
  });
  cleanup(() => { mounted = false; stopUpdates(); });
  void refresh();
  return (
    <View class="flex-1 min-w-0 min-h-0 gap-2 p-4">
      <If when={!slide()}>
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class="text-lg font-semibold">{document()?.canvas.title ?? "Canvas"}</Text>
        <PanelAction onPress={props.close} label="Back to canvases" />
        <PanelAction disabled={saving()} onPress={() => void refresh()} label="Reload canvas" />
        <PanelAction disabled={!ready()} onPress={() => add("geo")} label="Add rectangle" />
        <PanelAction disabled={!ready()} onPress={() => add("note")} label="Add note" />
        <PanelAction disabled={!ready()} onPress={() => add("text")} label="Add text" />
        <PanelAction disabled={!ready()} onPress={() => add("frame")} label="Add slide frame" />
        <PanelAction disabled={!ready()} selected={drawing()} onPress={() => {
          cancelGesture();
          drawing.set(!drawing());
        }} label={drawing() ? "Select shapes" : "Draw ink"} />
        <PanelAction disabled={!ready()} onPress={() => add("ai_image_frame")} label="Add image frame" />
        <PanelAction disabled={!ready() || uploading()} onPress={() => void addImage()} label={uploading() ? "Uploading image…" : "Add image"} />
        <PanelAction disabled={!ready()} onPress={() => dispatch(model.undo())} label="Undo" />
        <PanelAction disabled={!ready()} onPress={() => dispatch(model.redo())} label="Redo" />
        <PanelAction disabled={!ready() || !selected()} onPress={() => {
          const shape = selected();
          if (!shape) return;
          commit({ op: "delete_shape", id: shape.id });
          selection.set(null);
          editingText.set(null);
        }} label="Delete selected shape" />
        <PanelAction disabled={!ready() || selected()?.text === undefined} onPress={() => editingText.set(selected()?.text ?? null)} label="Edit shape text" />
        <If when={selected()?.type === "geo" || selected()?.type === "path" || selected()?.type === "note"}>
          <PanelAction disabled={!ready() || saving()} selected={selected()?.style?.stroke === "sketch"} onPress={() => {
            const shape = selected();
            if (!shape) return;
            const stroke = shape.style?.stroke === "sketch" ? "solid" : "sketch";
            upsert({ ...shape, style: { ...shape.style, stroke } });
          }} label="Sketch outline" />
        </If>
        <PanelAction disabled={!ready() || !selected() || exporting()} onPress={() => void exportSelection("png")} label="Export selection as PNG" />
        <PanelAction disabled={!ready() || !selected() || exporting()} onPress={() => void exportSelection("svg")} label="Export selection as SVG" />
      </View>
      <CanvasDecks decks={() => document()?.canvas.decks ?? []}
        frames={() => ordered().filter(shape => shape.type === "frame")}
        ready={() => ready() && !saving()} commit={op => commit(op)}
        present={deck => { cancelGesture(); presentation.set({ deck, index: 0 }); }} />
      <If when={notice()}><Text>{notice()}</Text></If>
      <If when={platform.os !== "web" && ordered().some((shape) => shape.type === "html" && shape.asset_id)}>
        <BrowserPanelButton sdk={props.sdk} path={`/canvas/${props.canvasId}`} label="Open Canvas HTML in browser" />
      </If>
      <If when={selected()?.type === "image" && selected()?.asset_id}>
        <PanelAction disabled={generating()} onPress={() => {
          const asset = selected()?.asset_id;
          if (asset) toggleReference(asset);
        }} label={references().includes(selected()?.asset_id ?? "") ? "Remove reference image" : "Use as reference image"} />
      </If>
      <If when={annotationTarget()}>{(target) =>
        <If when={target().marks.length > 0}>
          <View class="flex-row flex-wrap items-center gap-2">
            <Each of={target().marks} key={mark => mark.id}>{(item, index) =>
              <PanelAction disabled={generating()} onPress={() => {
                const image = target().image.id;
                const id = item().id;
                const marks = chosenMarks(image);
                annotation.set({ image, marks: marks.includes(id) ? marks.filter(mark => mark !== id) : [...marks, id] });
              }}><Text>{chosenMarks(target().image.id).includes(item().id) ? "Remove mark" : "Use mark"} {item().text || item().title || `${item().type} ${index() + 1}`}</Text></PanelAction>
            }</Each>
            <PanelAction disabled={!ready() || saving() || uploading() || generating() || !props.canSend() || !chosenMarks(target().image.id).length}
              onPress={() => void regenerateImage()} label="Regenerate with annotations" />
          </View>
        </If>
      }</If>
      <If when={selected()?.type === "ai_image_frame" ? selected() : null}>{(frame) =>
        <View class="flex-row flex-wrap items-center gap-2">
          <PanelInput accessibilityLabel="Image prompt" value={promptFor(frame())}
            onChange={({ value }) => generationDraft.set({ frame: frame().id, text: value })} />
          <Text>{references().length} reference images</Text>
          <PanelAction disabled={!references().length || generating()} onPress={() => references.set([])} label="Clear references" />
          <PanelAction disabled={!ready() || saving() || generating() || frame().status === "pending" || !promptFor(frame()).trim() || !props.canSend()}
            onPress={() => void generate()} label="Generate image" />
          <If when={frame().status === "pending"}><Text>Waiting for image</Text></If>
        </View>
      }</If>
      <If when={editingText() !== null}>
        <View class="flex-row items-center gap-2">
          <PanelInput accessibilityLabel="Shape text" value={editingText() ?? ""} onChange={({ value }) => editingText.set(value)} />
          <PanelAction disabled={!ready()} onPress={() => {
            const shape = selected();
            const text = editingText();
            if (shape && text !== null) upsert({ ...shape, text });
            editingText.set(null);
          }} label="Save shape text" />
          <PanelAction onPress={() => editingText.set(null)} label="Cancel" />
        </View>
      </If>
      </If>
      <If when={slide()}>{current => <View class="flex-row flex-wrap items-center gap-2">
        <Text>Slide {slideIndex() + 1} of {slides().length} · {current().title || current().id}</Text>
        <PanelAction disabled={slideIndex() === 0} onPress={() => presentation.set({ ...presentation()!, index: slideIndex() - 1 })} label="Previous slide" />
        <PanelAction disabled={slideIndex() >= slides().length - 1} onPress={() => presentation.set({ ...presentation()!, index: slideIndex() + 1 })} label="Next slide" />
        <PanelAction onPress={() => presentation.set(null)} label="Exit presentation" />
      </View>}</If>
      <View class="flex-1 min-h-0 overflow-hidden" onLayout={({ bounds }) => viewport.set(bounds.size)}>
      <Canvas class="flex-1 min-h-0 rounded-md" accessibilityLabel="Canvas drawing"
        onStartShouldSetResponder={() => ready() && !slide()}
        onResponderGrant={grant}
        onResponderMove={move}
        onResponderRelease={release}
        onResponderTerminate={cancelGesture}
        onWheel={(event) => { if (!slide()) offset.set({ x: offset().x - event.delta.x, y: offset().y - event.delta.y }); }}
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
            <CanvasHtmlFrame html={assets().get(key()) ?? ""}
              style={{ position: "absolute", left: transform().x + geometry().x * transform().scale, top: transform().y + geometry().y * transform().scale,
                width: geometry().w * transform().scale, height: geometry().h * transform().scale,
                clipPath: clip() ?? "none",
                pointerEvents: !slide() && selection() === shape().id && !preview() ? "auto" : "none" }} />
          </If>;
        }}
      </Each>
      </View>
    </View>
  );
}
