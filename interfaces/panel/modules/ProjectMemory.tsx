import { type Translator } from "../i18n";
import { cleanup, List, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { type PanelSdk, RpcError } from "../shell/sdk";

type Note = { id: string; content: string; category: string; tags: string[]; link_count: number };
type ProjectNotes = { facts: Note[]; total: number };

export function ProjectMemory(props: { sdk: PanelSdk; projectId: string; t: Translator; onUnavailable: () => void }) {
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
      <Text class="font-semibold text-foreground">{props.t("projects.panel.project_memory")}</Text>
      <Button disabled={loading()} onPress={() => void load()}><Text>{props.t("projects.panel.refresh_project_memory")}</Text></Button>
    </View>
    <If when={loading()}><Text class="text-muted-foreground">{props.t("projects.panel.loading_project_notes")}</Text></If>
    <If when={error()}><Text class="text-destructive">{props.t("projects.panel.could_not_load_project_notes")}</Text></If>
    <If when={notes()}>{(result) => <View class="flex-1 gap-2">
      <Text class="text-muted-foreground">{props.t("projects.panel.length_of_total_notes", { length: String(result().facts.length), total: String(result().total) })}</Text>
      <List each={result().facts} keyExtractor={(note) => note.id} class="flex-1"
        empty={<Text class="text-muted-foreground">{props.t("projects.panel.no_notes_in_this_project")}</Text>}>
        {(row) => <View class="gap-1 border-b border-border px-2 py-3">
          <Text class="text-foreground">{row().content}</Text>
          <Text class="text-muted-foreground">{row().category} · {props.t("projects.panel.link_count_links", { link_count: String(row().link_count) })}</Text>
          <If when={row().tags.length > 0}><Text class="text-muted-foreground">{row().tags.join(", ")}</Text></If>
        </View>}
      </List>
    </View>}</If>
  </View>;
}
