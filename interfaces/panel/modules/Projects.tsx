import { cleanup, effect, Scroll, signal, Text, untracked, View } from "nsh";
import { Button, Input } from "nsh/base";
import { NavigationRow, PANEL_CARD, PANEL_FIELD, PANEL_PAGE_BODY } from "../shell/panelLook";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { ProjectChannels } from "./ProjectChannels";
import { ProjectMembers } from "./ProjectMembers";
import { ProjectMemory } from "./ProjectMemory";
import { ProjectBoard } from "./ProjectBoard";
import { ProjectWorkspace } from "./ProjectWorkspace";
import { ProjectWorkspaceSettings } from "./ProjectWorkspaceSettings";

type Project = {
  id: string;
  name: string;
  status: string;
  workspace_path: string | null;
  member_ids: string[];
  owner_user_id: string | null;
  manageable: boolean;
};

export function Projects(props: { sdk: PanelSdk }) {
  const { sdk } = props;
  const projects = signal<Project[] | null>(null);
  const projectId = signal<string | null>(null);
  const overview = signal<Project | null>(null);
  const section = signal<"workspace" | "members" | "workspace-settings" | "channels" | "memory" | "board" | null>(null);
  const createDraft = signal<string | null>(null);
  const renameDraft = signal<string | null>(null);
  const archiveConfirm = signal(false);
  const writing = signal(false);
  const notice = signal<string | null>(null);
  const loading = signal(false);
  const error = signal<string | null>(null);
  const refreshPending = signal(false);
  let generation = 0;
  cleanup(() => { generation += 1; });

  async function show(id: string | null, confirmed?: string, preserveView = false) {
    const request = ++generation;
    const current = () => request === generation && sdk.active();
    if (!preserveView) {
      refreshPending.set(false);
      projectId.set(id);
      overview.set(null);
      section.set(null);
      createDraft.set(null);
      renameDraft.set(null);
      archiveConfirm.set(false);
      notice.set(confirmed ?? null);
      writing.set(false);
      if (!id) projects.set(null);
    }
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
      if (id && failure instanceof RpcError && failure.code === -32009) {
        projectUnavailable();
      } else {
        error.set(id ? "The project could not be loaded." : "Projects could not be loaded.");
      }
    } finally {
      if (current()) loading.set(false);
    }
  }

  async function create() {
    const name = createDraft()?.trim();
    if (!name || projectId() || writing()) return;
    const request = generation;
    const current = () => request === generation && sdk.active();
    writing.set(true);
    notice.set(null);
    error.set(null);
    try {
      const { project } = await sdk.invoke("projects.create", { name }) as { project: Project };
      if (!current()) return;
      if (!project.id || project.name !== name) throw new Error("Unexpected project create result");
      await show(project.id, "Project created.");
    } catch {
      if (!current()) return;
      createDraft.set(null);
      projects.set(null);
      error.set("Project creation could not be confirmed. Refresh projects before retrying.");
    } finally {
      if (current()) writing.set(false);
    }
  }

  async function openRoom(project: Project) {
    if (writing()) return;
    const request = generation;
    const current = () => request === generation && sdk.active();
    writing.set(true);
    notice.set(null);
    error.set(null);
    try {
      const result = await sdk.invoke("projects.room_session", { id: project.id }) as { id: string; session_key: string };
      if (!current()) return;
      if (result.id !== project.id || !result.session_key ||
          !sdk.navigate("aleph:chat", { session_key: result.session_key, room_project_id: project.id })) {
        error.set("Unable to open the project conversation.");
      }
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === -32009) projectUnavailable();
      else error.set("Unable to open the project conversation.");
    } finally {
      if (current()) writing.set(false);
    }
  }

  async function change(project: Project, action: "rename" | "archive") {
    const name = renameDraft()?.trim();
    if (!project.manageable || writing()) return;
    if (action === "rename" && (!name || name === project.name)) return;
    if (action === "archive" && (!archiveConfirm() || project.status !== "active")) return;
    const request = generation;
    const current = () => request === generation && sdk.active();
    writing.set(true);
    notice.set(null);
    error.set(null);
    try {
      if (action === "archive") {
        const result = await sdk.invoke("projects.archive", { id: project.id }) as { id: string; status: string };
        if (!current()) return;
        if (result.id !== project.id || result.status !== "archived") {
          throw new Error("Unexpected project archive result");
        }
        await show(null, "Project archived.");
      } else {
        const result = await sdk.invoke("projects.rename", { id: project.id, name }) as { project: Project };
        if (!current()) return;
        if (result.project.id !== project.id || result.project.name !== name) {
          throw new Error("Unexpected project rename result");
        }
        overview.set(result.project);
        notice.set("Project name saved.");
      }
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === -32009) {
        overview.set(null);
        error.set("This project is unavailable.");
      } else if (failure instanceof RpcError && failure.code === -32008) {
        overview.set({ ...project, manageable: false });
        error.set("Core refused the change. Project management access is required.");
      } else {
        error.set("The change could not be confirmed. Refresh the project before retrying.");
      }
    } finally {
      if (current()) {
        renameDraft.set(null);
        archiveConfirm.set(false);
        writing.set(false);
      }
    }
  }

  function projectUnavailable() {
    overview.set(null);
    section.set(null);
    error.set("This project is unavailable.");
  }

  const requestedProject = sdk.intent()?.project_id;
  void show(typeof requestedProject === "string" && requestedProject ? requestedProject : null);
  cleanup(sdk.on("projects.changed", ({ topic, data }) => {
    const changed = (data as { project_id?: unknown } | null)?.project_id;
    if (topic === "projects.changed" && typeof changed === "string" && (!projectId() || projectId() === changed)) {
      refreshPending.set(true);
    }
  }));
  effect(() => {
    if (refreshPending() && !loading() && !writing()) {
      untracked(() => {
        refreshPending.set(false);
        void show(projectId(), undefined, true);
      });
    }
  });

  return (
    <View class={PANEL_PAGE_BODY}>
      <View class="flex-row flex-wrap gap-2">
        <If when={projectId()}><Button disabled={writing()} onPress={() => void show(null)}><Text>All projects</Text></Button></If>
        <Button onPress={() => void show(projectId())} disabled={loading() || writing()}><Text>Refresh projects</Text></Button>
      </View>
      <If when={loading()}><Text class="text-muted-foreground">Loading projects…</Text></If>
      <If when={notice()}>{(message) => <Text class="text-muted-foreground">{message()}</Text>}</If>
      <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={section() ? overview() : null} else={
        <Scroll class="flex-1" scrollbar>
          <View class="gap-2">
            <If when={!projectId()}>
              <If when={createDraft() === null} else={
                <View class={`${PANEL_CARD} gap-2 p-3`}>
                  <Input class={PANEL_FIELD} accessibilityLabel="New project name" value={createDraft() ?? ""} readonly={writing()}
                    onChange={({ value }) => createDraft.set(value)} />
                  <View class="flex-row flex-wrap gap-2">
                    <Button disabled={writing() || !createDraft()?.trim()} onPress={() => void create()}>
                      <Text>Create project</Text>
                    </Button>
                    <Button disabled={writing()} onPress={() => createDraft.set(null)}><Text>Cancel creation</Text></Button>
                  </View>
                </View>
              }>
                <Button class="self-start" disabled={loading() || projects() === null}
                  onPress={() => { error.set(null); notice.set(null); createDraft.set(""); }}><Text>New project</Text></Button>
              </If>
              <If when={projects()?.length === 0}><Text class="text-muted-foreground">No visible projects.</Text></If>
              <Each of={projects() ?? []} key={(project) => project.id}>
                {(project) => <NavigationRow label={`Open project ${project().name}`}
                  disabled={writing() || createDraft() !== null} onPress={() => void show(project().id)}>
                  <Text class="text-sm text-foreground">{project().name}</Text>
                </NavigationRow>}
              </Each>
            </If>
            <If when={overview()}>
              {(project) => <View class={`${PANEL_CARD} gap-2 p-3`}>
                <Text class="font-semibold text-foreground">{project().name}</Text>
                <Text class="text-muted-foreground">Status · {project().status}</Text>
                <Text class="text-muted-foreground">Members · {project().member_ids.length}</Text>
                <Text class="text-muted-foreground">{project().workspace_path ?? "No workspace bound"}</Text>
                <View class="flex-row flex-wrap gap-2">
                  <Button disabled={writing()} onPress={() => void openRoom(project())}><Text>Open project chat</Text></Button>
                  <Button disabled={writing()} onPress={() => section.set("workspace")}><Text>Open workspace</Text></Button>
                  <Button disabled={writing()} onPress={() => section.set("members")}><Text>Open project members</Text></Button>
                  <Button disabled={writing()} onPress={() => section.set("channels")}><Text>Open project channels</Text></Button>
                  <Button disabled={writing()} onPress={() => section.set("memory")}><Text>Open project memory</Text></Button>
                  <Button disabled={writing()} onPress={() => section.set("board")}><Text>Open project board</Text></Button>
                  <If when={project().manageable && renameDraft() === null && !archiveConfirm()}>
                    <Button disabled={writing()} onPress={() => section.set("workspace-settings")}>
                      <Text>Workspace settings</Text>
                    </Button>
                    <Button onPress={() => { notice.set(null); error.set(null); renameDraft.set(project().name); }}>
                      <Text>Rename project</Text>
                    </Button>
                    <If when={project().status === "active"}>
                      <Button onPress={() => { notice.set(null); error.set(null); archiveConfirm.set(true); }}>
                        <Text>Archive project</Text>
                      </Button>
                    </If>
                  </If>
                </View>
                <If when={renameDraft() !== null}>
                  <Input accessibilityLabel="Project name" value={renameDraft() ?? ""} readonly={writing()}
                    onChange={({ value }) => renameDraft.set(value)} />
                  <View class="flex-row flex-wrap gap-2">
                    <Button disabled={writing() || !renameDraft()?.trim() || renameDraft()?.trim() === project().name}
                      onPress={() => void change(project(), "rename")}><Text>Save project name</Text></Button>
                    <Button disabled={writing()} onPress={() => renameDraft.set(null)}><Text>Cancel rename</Text></Button>
                  </View>
                </If>
                <If when={archiveConfirm()}>
                  <Text class="text-muted-foreground">Archiving removes this project from the active list and keeps its roster and memory.</Text>
                  <View class="flex-row flex-wrap gap-2">
                    <Button disabled={writing()} onPress={() => void change(project(), "archive")}><Text>Confirm archive</Text></Button>
                    <Button disabled={writing()} onPress={() => archiveConfirm.set(false)}><Text>Cancel archive</Text></Button>
                  </View>
                </If>
              </View>}
            </If>
          </View>
        </Scroll>
      }>{(project) => <View class="flex-1 gap-2">
        <Button class="self-start" onPress={() => {
          if (section() === "members") void show(project().id);
          else section.set(null);
        }}><Text>Project overview</Text></Button>
        <If when={section() === "workspace"}><ProjectWorkspace sdk={sdk} projectId={project().id} /></If>
        <If when={section() === "members"}>
          <ProjectMembers sdk={sdk} projectId={project().id} ownerId={project().owner_user_id}
            manageable={project().manageable} onUnavailable={projectUnavailable} />
        </If>
        <If when={section() === "workspace-settings"}>
          <Scroll class="flex-1" style={{ minHeight: 0 }}>
            <ProjectWorkspaceSettings sdk={sdk} projectId={project().id} workspacePath={project().workspace_path}
              onUnavailable={projectUnavailable} onSaved={(path) => {
                section.set(null);
                overview.set({ ...project(), workspace_path: path });
                notice.set(path === null ? "Workspace folder unbound." : "Workspace folder saved.");
              }} />
          </Scroll>
        </If>
        <If when={section() === "channels"}>
          <ProjectChannels sdk={sdk} projectId={project().id} canWrite={project().manageable} onUnavailable={projectUnavailable} />
        </If>
        <If when={section() === "memory"}>
          <ProjectMemory sdk={sdk} projectId={project().id} onUnavailable={projectUnavailable} />
        </If>
        <If when={section() === "board"}>
          <ProjectBoard sdk={sdk} projectId={project().id} onUnavailable={projectUnavailable} />
        </If>
      </View>}</If>
    </View>
  );
}
