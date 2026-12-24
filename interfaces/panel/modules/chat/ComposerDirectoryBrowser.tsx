import { messageSignal, type MessageRef, type Translator } from "../../i18n";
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
  t: Translator;
  mode: "existing" | "new";
  disabled: boolean;
  back: () => void;
  draft: boolean;
  select: (choice: DirectoryChoice) => void;
}) {
  const roots = signal<Root[] | null>(null);
  const listing = signal<Listing | null>(null);
  const name = signal("");
  const busy = signal(false);
  const error = messageSignal(props.t);
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && props.sdk.active();
  const disabled = () => busy() || props.disabled;

  async function run(task: () => Promise<void>, failure: MessageRef) {
    if (!active() || busy()) return;
    busy.set(true);
    error.set("");
    try {
      await task();
    } catch (cause) {
      if (!active()) return;
      const code = cause instanceof RpcError ? cause.code : undefined;
      error.set(code === -32008
        ? { key: "chat.panel.directory_choosing_a_working_directory_requires_config", args: undefined }
        : code === -32600
          ? { key: "chat.panel.directory_this_folder_is_outside_the_allowed", args: undefined }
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

  const readFailed = (): MessageRef => ({ key: "chat.panel.directory_could_not_read_folders", args: undefined });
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
        error.set({ key: "chat.panel.directory_enter_a_single_folder_name", args: undefined });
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
      ? { key: "chat.panel.directory_could_not_create_the_folder_check", args: undefined }
      : { key: "chat.panel.directory_could_not_register_the_folder", args: undefined });
  }

  void loadRoots();

  return <View class="gap-1">
    <View class="flex-row items-center gap-2">
      <PanelAction class="self-start" disabled={busy()} onPress={props.back}
        accessibilityLabel={props.t("chat.panel.directory_back_to_working_directory_choices")}>
        <Text class="text-sm text-foreground">{props.t("chat.panel.directory_back")}</Text>
      </PanelAction>
      <Text class="text-xs font-medium text-foreground">{props.mode === "new"
        ? props.t("chat.panel.directory_new_blank") : props.t("chat.panel.directory_use_an_existing_folder")}</Text>
    </View>
    <If when={listing()} else={
      <View class="gap-1">
        <Scroll class="max-h-40" scrollbar>
          <Each of={roots() ?? []}>
            {(root) => <ComposerChoice title={root().label}
              accessibilityLabel={`${props.t("chat.panel.directory_open_location")}${root().label}`}
              description={root().label === root().path ? undefined : root().path}
              disabled={disabled()} onPress={() => openFolder(root().path)} />}
          </Each>
        </Scroll>
        <If when={roots()?.length === 0}>
          <Text class="text-xs text-muted-foreground">{props.t("chat.panel.directory_no_allowed_locations")}</Text>
        </If>
        <If when={roots() === null && !!error()}>
          <PanelAction class="self-start" disabled={disabled()} onPress={() => void loadRoots()} label={props.t("chat.panel.plan_retry")} />
        </If>
      </View>
    }>{(folder) => <View class="gap-1">
      <Text class="text-xs text-muted-foreground">{folder().path}</Text>
      <View class="flex-row gap-1">
        <PanelAction class="self-start" disabled={disabled()} onPress={() => { listing.set(null); error.set(""); }}
          label={props.t("chat.panel.directory_allowed_locations")} />
        <If when={folder().parent}>{(parent) =>
          <PanelAction class="self-start" disabled={disabled()} onPress={() => openFolder(parent())}
            label={props.t("chat.panel.directory_parent_folder")} />
        }</If>
      </View>
      <Scroll class="max-h-40" scrollbar>
        <Each of={folder().entries.filter((entry) => entry.is_dir)} key={(entry) => entry.path}>
          {(entry) => <ComposerChoice title={entry().name} disabled={disabled()}
            accessibilityLabel={`${props.t("chat.panel.directory_open_folder")}${entry().name}`}
            onPress={() => openFolder(entry().path)} />}
        </Each>
      </Scroll>
      <If when={props.mode === "new"}>
        <PanelInput accessibilityLabel={props.t("chat.panel.directory_folder_name")} placeholder={props.t("chat.panel.directory_folder_name")}
          disabled={disabled()} value={name()} onChange={({ value }) => name.set(value)} />
      </If>
      <PanelAction tone="primary" class="self-start" disabled={disabled() || (props.mode === "new" && !name().trim())} onPress={confirm}
        label={props.mode !== "new" ? props.t("chat.panel.directory_use_this_folder")
          : props.draft ? props.t("chat.panel.directory_create_folder") : props.t("chat.panel.directory_check_folder")} />
    </View>}</If>
    <If when={busy()}><PanelStatus message={props.t("chat.panel.directory_working")} /></If>
    <If when={error()}><PanelStatus error message={error()} /></If>
  </View>;
}
