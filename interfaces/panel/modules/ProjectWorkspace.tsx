import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { NavigationRow, PANEL_CONTROL, PanelHeader } from "../shell/panelLook";
import { type PanelSdk, RpcError } from "../shell/sdk";

type Entry = { name: string; is_dir: boolean; size: number };
type Listing = { root_bound: boolean; workspace_path?: string; entries: Entry[] };
type Preview = { content: string; truncated: boolean };

export function ProjectWorkspace(props: { sdk: PanelSdk; projectId: string }) {
  const { sdk, projectId } = props;
  const trail = signal<string[]>([]);
  const listing = signal<Listing | null>(null);
  const filename = signal<string | null>(null);
  const preview = signal<Preview | null>(null);
  const loading = signal(false);
  const error = signal<string | null>(null);
  let generation = 0;
  cleanup(() => { generation += 1; });

  async function open(path: string[], file?: string) {
    const request = ++generation;
    const current = () => request === generation && sdk.active();
    trail.set(path);
    filename.set(file ?? null);
    listing.set(null);
    preview.set(null);
    error.set(null);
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
        ? "This workspace item is unavailable."
        : file ? "The file preview could not be loaded." : "The workspace could not be loaded.");
    } finally {
      if (current()) loading.set(false);
    }
  }

  void open([]);

  return (
    <View class="min-h-0 flex-1 gap-2">
      <PanelHeader title={["Workspace", ...trail(), ...(filename() ? [filename()] : [])].join(" / ")}>
        <If when={filename() || trail().length > 0}>
          <Button class={PANEL_CONTROL} onPress={() => void open(filename() ? trail() : trail().slice(0, -1))}>
            <Text>{filename() ? "Back to folder" : "Parent folder"}</Text>
          </Button>
        </If>
        <Button class={PANEL_CONTROL} disabled={loading()} onPress={() => void open(trail(), filename() ?? undefined)}>
          <Text>Refresh workspace</Text>
        </Button>
      </PanelHeader>
      <If when={listing()?.workspace_path}>
        {(path) => <Text class="text-muted-foreground">{path()}</Text>}
      </If>
      <If when={loading()}><Text class="text-muted-foreground">Loading workspace…</Text></If>
      <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <Scroll class="flex-1" scrollbar>
        <View class="gap-2">
          <If when={listing()}>{(result) => <View class="gap-2">
            <If when={!result().root_bound}>
              <Text class="text-muted-foreground">No workspace bound</Text>
            </If>
            <If when={result().root_bound && result().entries.length === 0}>
              <Text class="text-muted-foreground">This folder is empty.</Text>
            </If>
            <Each of={result().entries} key={(entry) => entry.name}>
              {(entry) => <NavigationRow
                label={`Open ${entry().is_dir ? "folder" : "file"} ${entry().name}`}
                onPress={() => {
                  const item = entry();
                  void (item.is_dir ? open([...trail(), item.name]) : open(trail(), item.name));
                }}>
                <Text class="text-sm text-foreground">{entry().name}{entry().is_dir ? " /" : ` · ${entry().size} B`}</Text>
              </NavigationRow>}
            </Each>
          </View>}</If>
          <If when={preview()}>{(result) => <View class="gap-2">
            <If when={result().truncated}><Text class="text-muted-foreground">The file preview is truncated.</Text></If>
            <Text class="font-mono text-foreground">{result().content || "Empty file"}</Text>
          </View>}</If>
        </View>
      </Scroll>
    </View>
  );
}
