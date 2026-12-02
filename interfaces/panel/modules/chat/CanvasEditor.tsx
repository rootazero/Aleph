import { Canvas, cleanup, host, Image, OffscreenCanvas, Path2D, Picker, platform, signal, Text, View, WebView, type CanvasRenderingContext2D, type GestureResponderEvent, type WebViewProps, type WebViewRef } from "nsh";
import { Button, Input } from "nsh/base";
import { CanvasModel } from "aleph/panel";
import { RpcError, type PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import { encodeBase64, MAX_ATTACHMENT_BYTES, MAX_ATTACHMENT_COUNT } from "./draftAttachments";

export type CanvasAttachment = { name: string; mime_type: string; data: string };
export type CanvasSendResult = "sent" | "refused" | "unknown";

type Shape = {
  id: string; type: string; x: number; y: number; w: number; h: number; z: string;
  text?: string; title?: string; form?: string; d?: string; closed?: boolean; asset_id?: string;
  natural_w?: number; natural_h?: number;
  points?: [number, number, number][];
  prompt?: string; reference_asset_ids?: string[]; status?: "draft" | "pending" | "done" | "failed";
};
type Document = { canvas: { id: string; title: string; revision: number; shapes: Shape[] } };
type AssetChunk = { mime_type: string; data: string; offset: number; next_offset: number; size: number };
type UploadResult = { next_offset: number; asset_id: string | null };
type AssetLimits = { chunk: number; uploadChunk: number; max: number; htmlMax: number; images: [string, string][] };
type CanvasAsset = { kind: "html" | "image"; id: string };
type Batch = { canvas_id: string; base_revision: number; ops: unknown[] };
type AnnotationTarget = { image: Shape; marks: Shape[]; bounds: [number, number, number, number]; size: [number, number] };

type Drag = { shape: Shape; x: number; y: number };

function sandboxedFrame(html: string) {
  const restrictions = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; media-src data: blob:; font-src data:; base-uri 'none'; form-action 'none'";
  const content = `<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${restrictions}">${html}`
    .replaceAll("&", "&amp;").replaceAll('"', "&quot;").replaceAll("<", "&lt;");
  return `<!doctype html><meta charset="utf-8"><meta name="referrer" content="no-referrer"><meta http-equiv="Content-Security-Policy" content="${restrictions}; frame-src about:"><style>html,body,iframe{border:0;margin:0;width:100%;height:100%;display:block;overflow:hidden}</style><iframe title="Canvas HTML content" sandbox="allow-scripts" referrerpolicy="no-referrer" srcdoc="${content}"></iframe>`;
}

function CanvasHtmlFrame(props: { html: string; style: NonNullable<WebViewProps["style"]> }) {
  if (platform.os !== "web") {
    return <WebView html={sandboxedFrame(props.html)} incognito accessibilityLabel="Canvas HTML frame" style={props.style} />;
  }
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

function drawShape(cx: CanvasRenderingContext2D, shape: Shape, selected: boolean, image?: string) {
  const { x, y, w, h } = shape;
  cx.lineWidth = 1.5;
  cx.strokeStyle = "#465164";
  cx.fillStyle = shape.type === "note" ? "#fff0ae" : "#e4ebf6";
  if (image) {
    cx.drawImage(image, x, y, w, h);
  } else if (shape.type === "path" && shape.d) {
    cx.save();
    cx.translate(x, y);
    const path = new Path2D(shape.d);
    if (shape.closed) cx.fill(path);
    cx.stroke(path);
    cx.restore();
  } else if (shape.type === "ink" && shape.points?.length) {
    cx.beginPath();
    const [[firstX, firstY], ...points] = shape.points;
    cx.moveTo(x + firstX, y + firstY);
    for (const [nextX, nextY] of points) cx.lineTo(x + nextX, y + nextY);
    cx.stroke();
  } else if (shape.type === "geo" && shape.form === "ellipse") {
    cx.beginPath();
    cx.ellipse(x + w / 2, y + h / 2, w / 2, h / 2, 0, 0, Math.PI * 2);
    cx.fill();
    cx.stroke();
  } else if (shape.type !== "text") {
    if (shape.type !== "frame") cx.fillRect(x, y, w, h);
    cx.strokeRect(x, y, w, h);
  }
  const label = shape.text ?? shape.title;
  if (label) {
    cx.fillStyle = "#172235";
    cx.font = "14px sans-serif";
    cx.textBaseline = "top";
    for (const [index, line] of label.split("\n").slice(0, Math.max(1, Math.floor((h - 16) / 18))).entries()) {
      cx.fillText(line, x + 8, y + 8 + index * 18);
    }
  }
  if (selected) {
    cx.strokeStyle = "#386be1";
    cx.lineWidth = 2;
    cx.strokeRect(x - 3, y - 3, w + 6, h + 6);
  }
}

export function CanvasEditor(props: {
  canvasId: string;
  sdk: PanelSdk;
  canSend(): boolean;
  send(message: string, attachments: CanvasAttachment[]): Promise<CanvasSendResult>;
  close(): void;
}) {
  const model = new CanvasModel();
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
  let drag: Drag | null = null;
  let mounted = true;
  let frame = { width: 400, height: 300 };
  const active = () => mounted && props.sdk.active();
  const params = () => ({ canvas_id: props.canvasId });
  const publish = () => {
    document.set(model.document() as Document | null);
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
      if ((shape.type === "image" || shape.type === "html") && shape.asset_id) {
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
    preview.set(null);
    drag = null;
    try {
      for (let attempt = 0; attempt < 2; attempt += 1) {
        const reply = await props.sdk.invoke("canvas.get", params());
        if (!active()) return;
        const accepted = followChanges || attempt > 0
          ? model.refreshDocument(reply)
          : model.open(reply);
        if (!accepted) throw new Error("Invalid canvas");
        if (!model.needsRefresh()) {
          failedAssets.set(new Set());
          publish();
          ready.set(true);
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

  function add(kind: "geo" | "note" | "text" | "ai_image_frame") {
    const z = model.nextZ();
    if (typeof z !== "string") return;
    const { x, y } = offset();
    const shape: Shape = {
      id: newIdempotencyKey(), type: kind, x: Math.max(0, frame.width / 2 - x - 75),
      y: Math.max(0, frame.height / 2 - y - 45), w: 150, h: 90, z,
    };
    if (kind === "geo") shape.form = "rect";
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
      drawShape(context, image, false, source);
      for (const mark of marks) drawShape(context, mark, false);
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
    if (!ready()) return;
    const { x, y } = offset();
    const localX = event.locationX - x;
    const localY = event.locationY - y;
    const shape = ordered().reverse().find((shape) => localX >= shape.x && localX <= shape.x + shape.w
      && localY >= shape.y && localY <= shape.y + shape.h);
    selection.set(shape?.id ?? null);
    editingText.set(null);
    drag = shape ? { shape, x: localX, y: localY } : null;
  }

  function move(event: GestureResponderEvent) {
    if (!drag) return;
    const { x, y } = offset();
    preview.set({ ...drag.shape, x: drag.shape.x + event.locationX - x - drag.x, y: drag.shape.y + event.locationY - y - drag.y });
  }

  function release() {
    const shape = preview();
    if (shape && drag && (shape.x !== drag.shape.x || shape.y !== drag.shape.y)) upsert(shape);
    drag = null;
    preview.set(null);
  }

  const stopUpdates = props.sdk.on("canvas.updated", ({ topic, data }) => {
    if (!active() || topic !== "canvas.updated") return;
    if (model.observe(props.canvasId, data, ready())) {
      drag = null;
      preview.set(null);
      editingText.set(null);
      publish();
    }
    if (ready() && model.needsRefresh()) void refresh(true);
  });
  cleanup(() => { mounted = false; stopUpdates(); });
  void refresh();
  return (
    <View class="flex-1 min-w-0 min-h-0 gap-2 p-4">
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class="text-lg font-semibold">{document()?.canvas.title ?? "Canvas"}</Text>
        <Button onPress={props.close}><Text>Back to canvases</Text></Button>
        <Button disabled={saving()} onPress={() => void refresh()}><Text>Reload canvas</Text></Button>
        <Button disabled={!ready()} onPress={() => add("geo")}><Text>Add rectangle</Text></Button>
        <Button disabled={!ready()} onPress={() => add("note")}><Text>Add note</Text></Button>
        <Button disabled={!ready()} onPress={() => add("text")}><Text>Add text</Text></Button>
        <Button disabled={!ready()} onPress={() => add("ai_image_frame")}><Text>Add image frame</Text></Button>
        <Button disabled={!ready() || uploading()} onPress={() => void addImage()}><Text>{uploading() ? "Uploading image…" : "Add image"}</Text></Button>
        <Button disabled={!ready()} onPress={() => dispatch(model.undo())}><Text>Undo</Text></Button>
        <Button disabled={!ready()} onPress={() => dispatch(model.redo())}><Text>Redo</Text></Button>
        <Button disabled={!ready() || !selected()} onPress={() => {
          const shape = selected();
          if (!shape) return;
          commit({ op: "delete_shape", id: shape.id });
          selection.set(null);
          editingText.set(null);
        }}><Text>Delete selected shape</Text></Button>
        <Button disabled={!ready() || selected()?.text === undefined} onPress={() => editingText.set(selected()?.text ?? null)}><Text>Edit shape text</Text></Button>
      </View>
      <If when={notice()}><Text>{notice()}</Text></If>
      <If when={selected()?.type === "image" && selected()?.asset_id}>
        <Button disabled={generating()} onPress={() => {
          const asset = selected()?.asset_id;
          if (asset) toggleReference(asset);
        }}><Text>{references().includes(selected()?.asset_id ?? "") ? "Remove reference image" : "Use as reference image"}</Text></Button>
      </If>
      <If when={annotationTarget()}>{(target) =>
        <If when={target().marks.length > 0}>
          <View class="flex-row flex-wrap items-center gap-2">
            <Each of={target().marks} key={mark => mark.id}>{(item, index) =>
              <Button disabled={generating()} onPress={() => {
                const image = target().image.id;
                const id = item().id;
                const marks = chosenMarks(image);
                annotation.set({ image, marks: marks.includes(id) ? marks.filter(mark => mark !== id) : [...marks, id] });
              }}><Text>{chosenMarks(target().image.id).includes(item().id) ? "Remove mark" : "Use mark"} {item().text || item().title || `${item().type} ${index() + 1}`}</Text></Button>
            }</Each>
            <Button disabled={!ready() || saving() || uploading() || generating() || !props.canSend() || !chosenMarks(target().image.id).length}
              onPress={() => void regenerateImage()}><Text>Regenerate with annotations</Text></Button>
          </View>
        </If>
      }</If>
      <If when={selected()?.type === "ai_image_frame" ? selected() : null}>{(frame) =>
        <View class="flex-row flex-wrap items-center gap-2">
          <Input accessibilityLabel="Image prompt" value={promptFor(frame())}
            onChange={({ value }) => generationDraft.set({ frame: frame().id, text: value })} />
          <Text>{references().length} reference images</Text>
          <Button disabled={!references().length || generating()} onPress={() => references.set([])}><Text>Clear references</Text></Button>
          <Button disabled={!ready() || saving() || generating() || frame().status === "pending" || !promptFor(frame()).trim() || !props.canSend()}
            onPress={() => void generate()}><Text>Generate image</Text></Button>
          <If when={frame().status === "pending"}><Text>Waiting for image</Text></If>
        </View>
      }</If>
      <If when={editingText() !== null}>
        <View class="flex-row items-center gap-2">
          <Input accessibilityLabel="Shape text" value={editingText() ?? ""} onChange={({ value }) => editingText.set(value)} />
          <Button disabled={!ready()} onPress={() => {
            const shape = selected();
            const text = editingText();
            if (shape && text !== null) upsert({ ...shape, text });
            editingText.set(null);
          }}><Text>Save shape text</Text></Button>
          <Button onPress={() => editingText.set(null)}><Text>Cancel</Text></Button>
        </View>
      </If>
      <View class="flex-1 min-h-0 overflow-hidden">
      <Canvas class="flex-1 min-h-0 rounded-md" accessibilityLabel="Canvas drawing"
        onStartShouldSetResponder={() => ready()}
        onResponderGrant={grant}
        onResponderMove={move}
        onResponderRelease={release}
        onResponderTerminate={() => { drag = null; preview.set(null); }}
        onWheel={(event) => offset.set({ x: offset().x - event.delta.x, y: offset().y - event.delta.y })}
        draw={(cx, size) => {
          frame = size;
          cx.fillStyle = "#f5f7fb";
          cx.fillRect(0, 0, size.width, size.height);
          const { x, y } = offset();
          cx.translate(x, y);
          const moving = preview();
          const sources = assets();
          for (const shape of ordered()) {
            drawShape(cx, moving?.id === shape.id ? moving : shape, selection() === shape.id,
              shape.type === "image" && shape.asset_id ? sources.get(`image:${shape.asset_id}`) : undefined);
          }
        }}
      />
      <Each of={ordered().filter((shape) => shape.type === "html" && shape.asset_id)}
        key={(shape) => `${shape.id}:${shape.asset_id}`}>
        {(shape) => {
          const key = () => `html:${shape().asset_id}`;
          const geometry = () => {
            const moving = preview();
            return moving?.id === shape().id ? moving : shape();
          };
          return <If when={assets().has(key())}>
            <CanvasHtmlFrame html={assets().get(key()) ?? ""}
              style={{ position: "absolute", left: offset().x + geometry().x, top: offset().y + geometry().y,
                width: geometry().w, height: geometry().h,
                pointerEvents: selection() === shape().id && !preview() ? "auto" : "none" }} />
          </If>;
        }}
      </Each>
      </View>
    </View>
  );
}
