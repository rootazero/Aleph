import { cleanup, Scroll, signal, Text, View } from "nsh";
import { type PanelSdk, RpcError } from "../../shell/sdk";
import { PanelAction, PanelInput, PanelStatus } from "../../ui";
import type { DirectoryChoice } from "./directory";
import { ComposerChoice } from "./ComposerPopover";

type Root = { label: string; path: string };
type Listing = {
  path: string;
  parent?: string | null;
  entries: { name: string; path: string; is_dir: boolean }[];
};

export function ComposerDirectoryBrowser(props: {
  sdk: PanelSdk;
  chinese: boolean;
  mode: "existing" | "new";
  disabled: boolean;
  back: () => void;
  draft: boolean;
  select: (choice: DirectoryChoice) => void;
}) {
  const label = (zh: string, en: string) => props.chinese ? zh : en;
  const roots = signal<Root[] | null>(null);
  const listing = signal<Listing | null>(null);
  const name = signal("");
  const busy = signal(false);
  const error = signal("");
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && props.sdk.active();
  const disabled = () => busy() || props.disabled;

  async function run(task: () => Promise<void>, failure: string) {
    if (!active() || busy()) return;
    busy.set(true);
    error.set("");
    try {
      await task();
    } catch (cause) {
      if (!active()) return;
      const code = cause instanceof RpcError ? cause.code : undefined;
      error.set(code === -32008
        ? label("选择工作目录需要配置权限或本机连接。", "Choosing a working directory requires config access or a local connection.")
        : code === -32600
          ? label("此目录超出允许访问的范围。", "This folder is outside the allowed locations.")
          : failure);
    } finally {
      if (active()) busy.set(false);
    }
  }

  async function readFolder(path: string) {
    const result = await props.sdk.invoke("fs.list_dir", { path }) as Listing | null;
    if (!active()) return;
    if (!result?.path || !Array.isArray(result.entries)) throw new Error("Invalid directory listing");
    listing.set(result);
  }

  const readFailed = () => label("无法读取目录。", "Could not read folders.");
  function loadRoots() {
    return run(async () => {
      const result = await props.sdk.invoke("fs.allowed_roots") as { roots: Root[] } | null;
      if (!active()) return;
      if (!Array.isArray(result?.roots)) throw new Error("Invalid directory roots");
      roots.set(result.roots);
      if (result.roots.length === 1) await readFolder(result.roots[0].path);
    }, readFailed());
  }

  function openFolder(path: string) {
    if (!disabled()) void run(() => readFolder(path), readFailed());
  }

  function confirm() {
    const path = listing()?.path;
    const folderName = name().trim();
    const create = props.mode === "new";
    if (disabled() || !path || (create && !folderName)) return;
    if (!props.draft) {
      if (!create) return props.select({ action: "switch", path });
      if (/[/\\\x00-\x1f\x7f-\x9f]/.test(folderName) || folderName === "." || folderName === "..") {
        error.set(label("请输入单个目录名。", "Enter a single folder name."));
        return;
      }
      const separator = path.startsWith("/") || path.includes("/") ? "/" : "\\";
      return props.select({ action: "check_create", path: `${path.endsWith(separator) ? path : path + separator}${folderName}` });
    }
    void run(async () => {
      const result = (create
        ? await props.sdk.invoke("projects.create_blank", { parent: path, name: folderName, require_allowed_root: true })
        : await props.sdk.invoke("projects.add", { path })) as {
        project?: { id: string; name: string; workspace_path: string | null };
      } | null;
      if (!active()) return;
      const project = result?.project;
      if (!project?.id || !project.name || !project.workspace_path) throw new Error("Invalid registered project");
      props.select({ action: "switch", path: project.workspace_path });
    }, create
      ? label("无法创建目录。请确认名称有效且未被使用。", "Could not create the folder. Check that the name is valid and unused.")
      : label("无法登记目录。", "Could not register the folder."));
  }

  void loadRoots();

  return <View class="gap-1">
    <View class="flex-row items-center gap-2">
      <PanelAction class="self-start" disabled={busy()} onPress={props.back}
        accessibilityLabel={label("返回工作目录选项", "Back to working directory choices")}>
        <Text class="text-sm text-foreground">{label("返回", "Back")}</Text>
      </PanelAction>
      <Text class="text-xs font-medium text-foreground">{props.mode === "new"
        ? label("新建空目录", "New blank") : label("使用现有目录", "Use an existing folder")}</Text>
    </View>
    <If when={listing()} else={
      <View class="gap-1">
        <Scroll class="max-h-40" scrollbar>
          <Each of={roots() ?? []}>
            {(root) => <ComposerChoice title={root().label}
              accessibilityLabel={`${label("打开位置 ", "Open location ")}${root().label}`}
              description={root().label === root().path ? undefined : root().path}
              disabled={disabled()} onPress={() => openFolder(root().path)} />}
          </Each>
        </Scroll>
        <If when={roots()?.length === 0}>
          <Text class="text-xs text-muted-foreground">{label("没有允许浏览的位置。", "No allowed locations.")}</Text>
        </If>
        <If when={roots() === null && !!error()}>
          <PanelAction class="self-start" disabled={disabled()} onPress={() => void loadRoots()} label={label("重试", "Retry")} />
        </If>
      </View>
    }>{(folder) => <View class="gap-1">
      <Text class="text-xs text-muted-foreground">{folder().path}</Text>
      <View class="flex-row gap-1">
        <PanelAction class="self-start" disabled={disabled()} onPress={() => { listing.set(null); error.set(""); }}
          label={label("允许的位置", "Allowed locations")} />
        <If when={folder().parent}>{(parent) =>
          <PanelAction class="self-start" disabled={disabled()} onPress={() => openFolder(parent())}
            label={label("上一级", "Parent folder")} />
        }</If>
      </View>
      <Scroll class="max-h-40" scrollbar>
        <Each of={folder().entries.filter((entry) => entry.is_dir)} key={(entry) => entry.path}>
          {(entry) => <ComposerChoice title={entry().name} disabled={disabled()}
            accessibilityLabel={`${label("打开目录 ", "Open folder ")}${entry().name}`}
            onPress={() => openFolder(entry().path)} />}
        </Each>
      </Scroll>
      <If when={props.mode === "new"}>
        <PanelInput accessibilityLabel={label("目录名称", "Folder name")} placeholder={label("目录名称", "Folder name")}
          disabled={disabled()} value={name()} onChange={({ value }) => name.set(value)} />
      </If>
      <PanelAction tone="primary" class="self-start" disabled={disabled() || (props.mode === "new" && !name().trim())} onPress={confirm}
        label={props.mode !== "new" ? label("使用此目录", "Use this folder")
          : props.draft ? label("创建目录", "Create folder") : label("检查目录", "Check folder")} />
    </View>}</If>
    <If when={busy()}><PanelStatus message={label("处理中…", "Working…")} /></If>
    <If when={error()}><PanelStatus error message={error()} /></If>
  </View>;
}
