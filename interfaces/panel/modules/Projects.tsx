import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { ProjectWorkspace } from "./ProjectWorkspace";

type Project = {
  id: string;
  name: string;
  status: string;
  workspace_path: string | null;
  member_ids: string[];
  manageable: boolean;
};

export function Projects(props: { sdk: PanelSdk }) {
  const { sdk } = props;
  const projects = signal<Project[] | null>(null);
  const projectId = signal<string | null>(null);
  const overview = signal<Project | null>(null);
  const workspaceOpen = signal(false);
  const renameDraft = signal<string | null>(null);
  const renaming = signal(false);
  const renameSaved = signal(false);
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
    renameDraft.set(null);
    renameSaved.set(false);
    renaming.set(false);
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

  async function rename(project: Project) {
    const name = renameDraft()?.trim();
    if (!project.manageable || !name || name === project.name || renaming()) return;
    const request = generation;
    const current = () => request === generation && sdk.active();
    renaming.set(true);
    renameSaved.set(false);
    error.set(null);
    try {
      const result = await sdk.invoke("projects.rename", { id: project.id, name }) as { project: Project };
      if (!current()) return;
      if (result.project.id !== project.id || result.project.name !== name) {
        throw new Error("Unexpected project rename result");
      }
      overview.set(result.project);
      renameDraft.set(null);
      renameSaved.set(true);
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === -32009) {
        overview.set(null);
        renameDraft.set(null);
        error.set("This project is unavailable.");
      } else if (failure instanceof RpcError && failure.code === -32008) {
        overview.set({ ...project, manageable: false });
        renameDraft.set(null);
        error.set("Core refused the rename. Project management access is required.");
      } else {
        renameDraft.set(null);
        error.set("The rename could not be confirmed. Refresh the project before retrying.");
      }
    } finally {
      if (current()) renaming.set(false);
    }
  }

  void show(null);

  return (
    <View class="flex-1 gap-3 p-4">
      <View class="flex-row flex-wrap gap-2">
        <If when={projectId()}><Button disabled={renaming()} onPress={() => void show(null)}><Text>All projects</Text></Button></If>
        <Button onPress={() => void show(projectId())} disabled={loading() || renaming()}><Text>Refresh projects</Text></Button>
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
                <View class="flex-row flex-wrap gap-2">
                  <Button disabled={renaming()} onPress={() => workspaceOpen.set(true)}><Text>Open workspace</Text></Button>
                  <If when={project().manageable && renameDraft() === null}>
                    <Button onPress={() => { renameSaved.set(false); error.set(null); renameDraft.set(project().name); }}>
                      <Text>Rename project</Text>
                    </Button>
                  </If>
                </View>
                <If when={renameDraft() !== null}>
                  <Input accessibilityLabel="Project name" value={renameDraft() ?? ""} readonly={renaming()}
                    onChange={({ value }) => renameDraft.set(value)} />
                  <View class="flex-row flex-wrap gap-2">
                    <Button disabled={renaming() || !renameDraft()?.trim() || renameDraft()?.trim() === project().name}
                      onPress={() => void rename(project())}><Text>Save project name</Text></Button>
                    <Button disabled={renaming()} onPress={() => renameDraft.set(null)}><Text>Cancel rename</Text></Button>
                  </View>
                </If>
                <If when={renameSaved()}><Text class="text-muted-foreground">Project name saved.</Text></If>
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
