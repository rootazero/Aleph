import { cleanup, List, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { type PanelSdk, RpcError } from "../shell/sdk";

type Note = { id: string; content: string; category: string; tags: string[]; link_count: number };
type ProjectNotes = { facts: Note[]; total: number };

export function ProjectMemory(props: { sdk: PanelSdk; projectId: string; chinese: () => boolean; onUnavailable: () => void }) {
  const copy = (zh: string, en: string) => props.chinese() ? zh : en;
  const notes = signal<ProjectNotes | null>(null);
  const loading = signal(false);
  const error = signal(false);
  let disposed = false;
  cleanup(() => { disposed = true; });
  const active = () => !disposed && props.sdk.active();

  async function load() {
    if (loading()) return;
    notes.set(null);
    error.set(false);
    loading.set(true);
    try {
      const roster = await props.sdk.invoke("agents.list") as { default_id: string };
      if (!active()) return;
      const result = await props.sdk.invoke("projects.memory.list", {
        project_id: props.projectId, default_agent_id: roster.default_id,
      }) as ProjectNotes;
      if (active()) notes.set(result);
    } catch (cause) {
      if (!active()) return;
      if (cause instanceof RpcError && cause.code === -32009) props.onUnavailable();
      else error.set(true);
    } finally {
      if (active()) loading.set(false);
    }
  }

  void load();
  return <View class="flex-1 gap-2">
    <View class="flex-row flex-wrap items-center gap-2">
      <Text class="font-semibold text-foreground">{copy("项目记忆", "Project memory")}</Text>
      <Button disabled={loading()} onPress={() => void load()}><Text>{copy("刷新项目记忆", "Refresh project memory")}</Text></Button>
    </View>
    <If when={loading()}><Text class="text-muted-foreground">{copy("正在加载项目笔记…", "Loading project notes…")}</Text></If>
    <If when={error()}><Text class="text-destructive">{copy("无法加载项目笔记。", "Could not load project notes.")}</Text></If>
    <If when={notes()}>{(result) => <View class="flex-1 gap-2">
      <Text class="text-muted-foreground">{copy(`${result().facts.length} / ${result().total} 条笔记`, `${result().facts.length} of ${result().total} notes`)}</Text>
      <List each={result().facts} keyExtractor={(note) => note.id} class="flex-1"
        empty={<Text class="text-muted-foreground">{copy("此项目没有笔记。", "No notes in this project.")}</Text>}>
        {(row) => <View class="gap-1 border-b border-border px-2 py-3">
          <Text class="text-foreground">{row().content}</Text>
          <Text class="text-muted-foreground">{row().category} · {copy(`${row().link_count} 条链接`, `${row().link_count} links`)}</Text>
          <If when={row().tags.length > 0}><Text class="text-muted-foreground">{row().tags.join(", ")}</Text></If>
        </View>}
      </List>
    </View>}</If>
  </View>;
}
