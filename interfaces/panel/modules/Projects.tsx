import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { ProjectWorkspace } from "./ProjectWorkspace";

type Project = {
  id: string;
  name: string;
  status: string;
  workspace_path: string | null;
  member_ids: string[];
};

export function Projects(props: { sdk: PanelSdk }) {
  const { sdk } = props;
  const projects = signal<Project[] | null>(null);
  const projectId = signal<string | null>(null);
  const overview = signal<Project | null>(null);
  const workspaceOpen = signal(false);
  const loading = signal(false);
  const error = signal<string | null>(null);
  let generation = 0;
  cleanup(() => { generation += 1; });

  async function show(id: string | null) {
    const request = ++generation;
    const current = () => request === generation && sdk.active();
    projectId.set(id);
    overview.set(null);
    workspaceOpen.set(false);
    if (!id) projects.set(null);
    error.set(null);
    loading.set(true);
    try {
      if (id) {
        const result = await sdk.invoke("projects.get", { id }) as { project: Project };
        if (!current()) return;
        if (result.project.id !== id) throw new Error("Project changed during read");
        overview.set(result.project);
      } else {
        const result = await sdk.invoke("projects.list") as { projects: Project[] };
        if (current()) projects.set(result.projects);
      }
    } catch (failure) {
      if (!current()) return;
      error.set(id && failure instanceof RpcError && failure.code === -32009
        ? "This project is unavailable."
        : id ? "The project could not be loaded." : "Projects could not be loaded.");
    } finally {
      if (current()) loading.set(false);
    }
  }

  void show(null);

  return (
    <View class="flex-1 gap-3 p-4">
      <View class="flex-row flex-wrap gap-2">
        <If when={projectId()}><Button onPress={() => void show(null)}><Text>All projects</Text></Button></If>
        <Button onPress={() => void show(projectId())} disabled={loading()}><Text>Refresh projects</Text></Button>
      </View>
      <If when={loading()}><Text class="text-muted-foreground">Loading projects…</Text></If>
      <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={workspaceOpen() ? overview() : null} else={
        <Scroll class="flex-1" scrollbar>
          <View class="gap-2">
            <If when={!projectId()}>
              <If when={projects()?.length === 0}><Text class="text-muted-foreground">No visible projects.</Text></If>
              <Each of={projects() ?? []} key={(project) => project.id}>
                {(project) => <Button class="justify-start" accessibilityLabel={`Open project ${project().name}`}
                  onPress={() => void show(project().id)}>
                  <Text>{project().name}</Text>
                </Button>}
              </Each>
            </If>
            <If when={overview()}>
              {(project) => <View class="gap-2 rounded-md border border-border p-3">
                <Text class="font-semibold text-foreground">{project().name}</Text>
                <Text class="text-muted-foreground">Status · {project().status}</Text>
                <Text class="text-muted-foreground">Members · {project().member_ids.length}</Text>
                <Text class="text-muted-foreground">{project().workspace_path ?? "No workspace bound"}</Text>
                <Button onPress={() => workspaceOpen.set(true)}><Text>Open workspace</Text></Button>
              </View>}
            </If>
          </View>
        </Scroll>
      }>{(project) => <View class="flex-1 gap-2">
        <Button class="self-start" onPress={() => workspaceOpen.set(false)}><Text>Project overview</Text></Button>
        <ProjectWorkspace sdk={sdk} projectId={project().id} />
      </View>}</If>
    </View>
  );
}
