import { type Translator, messageSignal } from "../i18n";
import { cleanup, Scroll, signal, Text, View } from "nsh";
import { NavigationRow, PanelAction, PanelEmpty, PanelHeader, PanelStatus } from "../ui";
import { type PanelSdk, RpcError } from "../shell/sdk";

type Entry = { name: string; is_dir: boolean; size: number };
type Listing = { root_bound: boolean; workspace_path?: string; entries: Entry[] };
type Preview = { content: string; truncated: boolean };

export function ProjectWorkspace(props: { sdk: PanelSdk; projectId: string; t: Translator }) {
  const { sdk, projectId } = props;
  const trail = signal<string[]>([]);
  const listing = signal<Listing | null>(null);
  const filename = signal<string | null>(null);
  const preview = signal<Preview | null>(null);
  const loading = signal(false);
  const error = messageSignal(props.t);
  let generation = 0;
  cleanup(() => { generation += 1; });

  async function open(path: string[], file?: string) {
    const request = ++generation;
    const current = () => request === generation && sdk.active();
    trail.set(path);
    filename.set(file ?? null);
    listing.set(null);
    preview.set(null);
    error.set("");
    loading.set(true);
    try {
      if (file) {
        const result = await sdk.invoke("projects.workspace.read", {
          project_id: projectId, rel_path: [...path, file].join("/"),
        }) as Preview;
        if (current()) preview.set(result);
      } else {
        const result = await sdk.invoke("projects.workspace.list", {
          project_id: projectId, ...(path.length ? { rel_path: path.join("/") } : {}),
        }) as Listing;
        if (current()) listing.set(result);
      }
    } catch (failure) {
      if (!current()) return;
      error.set(failure instanceof RpcError && failure.code === -32009
        ? { key: "projects.panel.this_workspace_item_is_unavailable", args: undefined }
        : file ? { key: "projects.panel.the_file_preview_could_not_be_loaded", args: undefined }
          : { key: "projects.panel.the_workspace_could_not_be_loaded", args: undefined });
    } finally {
      if (current()) loading.set(false);
    }
  }

  void open([]);

  return (
    <View class="min-h-0 flex-1 gap-2">
      <PanelHeader title={[props.t("projects.panel.workspace"), ...trail(), ...(filename() ? [filename()] : [])].join(" / ")}>
        <If when={filename() || trail().length > 0}>
          <PanelAction onPress={() => void open(filename() ? trail() : trail().slice(0, -1))}
            label={filename() ? props.t("projects.panel.back_to_folder") : props.t("projects.panel.parent_folder")} />
        </If>
        <PanelAction tone="quiet" disabled={loading()} onPress={() => void open(trail(), filename() ?? undefined)}
          label={props.t("projects.panel.refresh_workspace")} />
      </PanelHeader>
      <If when={listing()?.workspace_path}>
        {(path) => <Text class="text-sm text-muted-foreground">{path()}</Text>}
      </If>
      <If when={loading()}><PanelStatus message={props.t("projects.panel.loading_workspace")} /></If>
      <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
      <Scroll class="flex-1" scrollbar>
        <View class="gap-2">
          <If when={listing()}>{(result) => <View class="gap-2">
            <If when={!result().root_bound}>
              <PanelEmpty text={props.t("projects.panel.no_workspace_bound")} />
            </If>
            <If when={result().root_bound && result().entries.length === 0}>
              <PanelEmpty text={props.t("projects.panel.this_folder_is_empty")} />
            </If>
            <Each of={result().entries} key={(entry) => entry.name}>
              {(entry) => <NavigationRow
                label={entry().is_dir ? props.t("projects.panel.open_folder_name", { name: String(entry().name) })
                  : props.t("projects.panel.open_file_name", { name: String(entry().name) })}
                onPress={() => {
                  const item = entry();
                  void (item.is_dir ? open([...trail(), item.name]) : open(trail(), item.name));
                }}>
                <Text class="text-sm tabular-nums text-foreground">{entry().name}{entry().is_dir ? " /" : ` · ${entry().size} B`}</Text>
              </NavigationRow>}
            </Each>
          </View>}</If>
          <If when={preview()}>{(result) => <View class="gap-2">
            <If when={result().truncated}><PanelStatus message={props.t("projects.panel.the_file_preview_is_truncated")} /></If>
            <Text class="font-mono text-sm text-foreground">{result().content || props.t("projects.panel.empty_file")}</Text>
          </View>}</If>
        </View>
      </Scroll>
    </View>
  );
}
