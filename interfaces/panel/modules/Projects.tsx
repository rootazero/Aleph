import { batch, cleanup, effect, horizontalSizeClass, Scroll, signal, Text, untracked, View, type JSX, type Signal } from "nsh";
import type { SetWorkbenchSidebarContent } from "../shell/Shell";
import { NavigationRow, PANEL_CARD, PANEL_PAGE_BODY, PanelAction, PanelInput } from "../shell/panelLook";
import { type PanelSdk, type ProjectRoom, RpcError } from "../shell/sdk";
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

export function Projects(props: {
  sdk: PanelSdk;
  chinese: () => boolean;
  chatAvailable: () => boolean;
  setSidebarContent?: SetWorkbenchSidebarContent;
  renderRoom: (room: ProjectRoom, draft: Signal<string>, back: () => void, unavailable: () => void) => JSX.Element;
}) {
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  const { sdk } = props;
  const projects = signal<Project[] | null>(null);
  const projectId = signal<string | null>(null);
  const overview = signal<Project | null>(null);
  const section = signal<"room" | "workspace" | "members" | "workspace-settings" | "channels" | "memory" | "board" | null>(null);
  const room = signal<ProjectRoom | null>(null);
  const roomDraft = signal("");
  let draftRoomKey: string | null = null;
  const openingRoom = signal(false);
  let roomRequest = 0;
  const createDraft = signal<string | null>(null);
  const renameDraft = signal<string | null>(null);
  const archiveConfirm = signal(false);
  const writing = signal(false);
  const notice = signal<string | null>(null);
  const loading = signal(false);
  const error = signal<string | null>(null);
  const refreshPending = signal(false);
  const directoryError = signal(false);
  let generation = 0;
  let directoryGeneration = 0;
  cleanup(() => { generation += 1; directoryGeneration += 1; });

  async function loadDirectory() {
    const request = ++directoryGeneration;
    const current = () => request === directoryGeneration && sdk.active();
    directoryError.set(false);
    try {
      const result = await sdk.invoke("projects.list") as { projects: Project[] };
      if (current()) projects.set(result.projects);
    } catch {
      if (current()) {
        projects.set(null);
        directoryError.set(true);
      }
    }
  }

  async function show(id: string | null, confirmed?: string, preserveView = false) {
    const request = ++generation;
    const current = () => request === generation && sdk.active();
    if (!preserveView) {
      refreshPending.set(false);
      projectId.set(id);
      overview.set(null);
      resetRoom();
      section.set(null);
      createDraft.set(null);
      renameDraft.set(null);
      archiveConfirm.set(false);
      notice.set(confirmed ?? null);
      writing.set(false);
      if (!id && !props.setSidebarContent) projects.set(null);
    }
    error.set(null);
    loading.set(true);
    try {
      if (id) {
        const result = await sdk.invoke("projects.get", { id }) as { project: Project };
        if (!current()) return;
        if (result.project.id !== id) throw new Error("Project changed during read");
        overview.set(result.project);
        if (props.setSidebarContent) {
          projects.update((rows) => rows?.map((row) => row.id === id ? result.project : row) ?? null);
        }
      } else {
        await loadDirectory();
      }
    } catch (failure) {
      if (!current()) return;
      if (id && failure instanceof RpcError && failure.code === -32009) {
        projectUnavailable();
      } else {
        error.set(id ? label("无法加载此项目。", "The project could not be loaded.")
          : label("无法加载项目。", "Projects could not be loaded."));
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
      await show(project.id, label("项目已创建。", "Project created."));
      if (props.setSidebarContent && projectId() === project.id && sdk.active()) void loadDirectory();
    } catch {
      if (!current()) return;
      createDraft.set(null);
      projects.set(null);
      error.set(label("无法确认项目已创建。请刷新项目列表后重试。", "Project creation could not be confirmed. Refresh projects before retrying."));
    } finally {
      if (current()) writing.set(false);
    }
  }

  function closeRoom() {
    ++roomRequest;
    batch(() => {
      openingRoom.set(false);
      if (section() === "room") section.set(null);
      room.set(null);
    });
  }

  function resetRoom() {
    closeRoom();
    draftRoomKey = null;
    roomDraft.set("");
  }

  effect(() => {
    if (!props.chatAvailable()) untracked(resetRoom);
  });

  async function openRoom(project: Project) {
    if (openingRoom() || writing() || !props.chatAvailable()) return;
    const request = ++roomRequest;
    const current = () => request === roomRequest && projectId() === project.id && sdk.active();
    openingRoom.set(true);
    notice.set(null);
    error.set(null);
    try {
      const result = await sdk.invoke("projects.room_session", { id: project.id }) as { id: string; session_key: string };
      if (!current()) return;
      if (result.id !== project.id || typeof result.session_key !== "string" || !result.session_key || !props.chatAvailable()) {
        error.set(label("无法打开项目对话。", "Unable to open the project conversation."));
        return;
      }
      if (draftRoomKey !== result.session_key) roomDraft.set("");
      draftRoomKey = result.session_key;
      batch(() => {
        room.set({ room_project_id: project.id, session_key: result.session_key });
        section.set("room");
      });
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === -32009) projectUnavailable();
      else error.set(label("无法打开项目对话。", "Unable to open the project conversation."));
    } finally {
      if (current()) openingRoom.set(false);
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
        await show(null, label("项目已归档。", "Project archived."));
      } else {
        const result = await sdk.invoke("projects.rename", { id: project.id, name }) as { project: Project };
        if (!current()) return;
        if (result.project.id !== project.id || result.project.name !== name) {
          throw new Error("Unexpected project rename result");
        }
        overview.set(result.project);
        projects.update((rows) => rows?.map((row) => row.id === project.id ? result.project : row) ?? null);
        notice.set(label("项目名称已保存。", "Project name saved."));
      }
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === -32009) {
        projectUnavailable();
      } else if (failure instanceof RpcError && failure.code === -32008) {
        overview.set({ ...project, manageable: false });
        error.set(label("Core 拒绝了此变更，需要项目管理权限。", "Core refused the change. Project management access is required."));
      } else {
        error.set(label("无法确认变更已生效。请刷新项目后重试。", "The change could not be confirmed. Refresh the project before retrying."));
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
    resetRoom();
    section.set(null);
    error.set(label("此项目不可用。", "This project is unavailable."));
  }

  const requestedProject = sdk.intent()?.project_id;
  const requestedId = typeof requestedProject === "string" && requestedProject ? requestedProject : null;
  if (requestedId && props.setSidebarContent) void loadDirectory();
  void show(requestedId);
  cleanup(sdk.on("projects.changed", ({ topic, data }) => {
    const changed = (data as { project_id?: unknown } | null)?.project_id;
    if (topic === "projects.changed" && typeof changed === "string") {
      if (!projectId() || projectId() === changed) refreshPending.set(true);
      if (projectId() && props.setSidebarContent) void loadDirectory();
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

  const directory = () => <View class="gap-2">
    <If when={createDraft() === null} else={
      <View class={`${PANEL_CARD} gap-2 p-3`}>
        <PanelInput accessibilityLabel={label("新项目名称", "New project name")} value={createDraft() ?? ""} readonly={writing()}
          onChange={({ value }) => createDraft.set(value)} />
        <View class="flex-row flex-wrap gap-2">
          <PanelAction tone="primary" disabled={writing() || !createDraft()?.trim()} onPress={() => void create()}>
            <Text>{label("创建项目", "Create project")}</Text>
          </PanelAction>
          <PanelAction disabled={writing()} onPress={() => createDraft.set(null)}><Text>{label("取消创建", "Cancel creation")}</Text></PanelAction>
        </View>
      </View>
    }>
      <PanelAction class="self-start" disabled={loading() || writing() || projects() === null} onPress={() => {
        if (projectId()) void show(null);
        error.set(null);
        notice.set(null);
        createDraft.set("");
      }}><Text>{label("新建项目", "New project")}</Text></PanelAction>
    </If>
    <If when={directoryError()}><Text class="text-destructive">{label("无法加载项目。", "Projects could not be loaded.")}</Text></If>
    <If when={loading() && projects() === null && !projectId()}><Text class="text-muted-foreground">{label("正在加载项目…", "Loading projects…")}</Text></If>
    <If when={projects()?.length === 0}><Text class="text-muted-foreground">{label("没有可见项目。", "No visible projects.")}</Text></If>
    <Each of={projects() ?? []} key={(project) => project.id}>
      {(project) => <NavigationRow label={label(`打开项目 ${project().name}`, `Open project ${project().name}`)}
        selected={projectId() === project().id} disabled={writing() || createDraft() !== null} onPress={() => void show(project().id)}>
        <Text class="truncate text-sm text-foreground">{project().name}</Text>
      </NavigationRow>}
    </Each>
  </View>;
  const refresh = () => <PanelAction tone="quiet" onPress={() => {
    if (projectId() && props.setSidebarContent) void loadDirectory();
    void show(projectId(), undefined, true);
  }} disabled={loading() || writing() || openingRoom()}><Text>{label("刷新项目", "Refresh projects")}</Text></PanelAction>;

  const sidebar = () => horizontalSizeClass() !== "compact" && props.setSidebarContent;
  effect(() => {
    const publish = sidebar();
    if (!publish) return;
    publish(() => <View role="navigation" testID="project-directory-sidebar" accessibilityLabel={label("项目目录", "Project directory")}
      class="min-h-0 flex-1 gap-2 px-2 pb-2">
      <View class="items-start">{refresh()}</View>
      <Scroll class="min-h-0 flex-1" scrollbar>{directory()}</Scroll>
    </View>);
    return () => publish(null);
  });

  return (
    <View class={PANEL_PAGE_BODY}>
      <View class="flex-row flex-wrap gap-2">
        <If when={projectId()}><PanelAction tone="quiet" disabled={writing()} onPress={() => void show(null)}><Text>{label("所有项目", "All projects")}</Text></PanelAction></If>
        <If when={!sidebar()}>{refresh()}</If>
      </View>
      <If when={loading() && projectId()}><Text class="text-muted-foreground">{label("正在加载项目…", "Loading projects…")}</Text></If>
      <If when={notice()}>{(message) => <Text class="text-muted-foreground">{message()}</Text>}</If>
      <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={section() ? overview() : null} else={
        <Scroll class="flex-1" scrollbar>
          <View class="gap-2">
            <If when={!sidebar() && !projectId()}>{directory()}</If>
            <If when={overview()}>
              {(project) => <View class={`${PANEL_CARD} gap-2 p-3`}>
                <Text class="font-semibold text-foreground">{project().name}</Text>
                <Text class="text-muted-foreground">{label("状态", "Status")} · {project().status === "active" ? label("活跃", "active")
                  : project().status === "archived" ? label("已归档", "archived") : project().status}</Text>
                <Text class="text-muted-foreground">{label("成员", "Members")} · {project().member_ids.length}</Text>
                <Text class="text-muted-foreground">{project().workspace_path ?? label("未绑定工作区", "No workspace bound")}</Text>
                <View class="flex-row flex-wrap gap-2">
                  <PanelAction disabled={writing() || openingRoom() || !props.chatAvailable()} busy={openingRoom()} onPress={() => void openRoom(project())}>
                    <Text>{label("打开项目对话", "Open project chat")}</Text>
                  </PanelAction>
                  <PanelAction disabled={writing()} onPress={() => section.set("workspace")}><Text>{label("打开工作区", "Open workspace")}</Text></PanelAction>
                  <PanelAction disabled={writing()} onPress={() => section.set("members")}><Text>{label("打开项目成员", "Open project members")}</Text></PanelAction>
                  <PanelAction disabled={writing()} onPress={() => section.set("channels")}><Text>{label("打开项目渠道", "Open project channels")}</Text></PanelAction>
                  <PanelAction disabled={writing()} onPress={() => section.set("memory")}><Text>{label("打开项目记忆", "Open project memory")}</Text></PanelAction>
                  <PanelAction disabled={writing()} onPress={() => section.set("board")}><Text>{label("打开项目看板", "Open project board")}</Text></PanelAction>
                  <If when={project().manageable && renameDraft() === null && !archiveConfirm()}>
                    <PanelAction disabled={writing()} onPress={() => section.set("workspace-settings")}>
                      <Text>{label("工作区设置", "Workspace settings")}</Text>
                    </PanelAction>
                    <PanelAction onPress={() => { notice.set(null); error.set(null); renameDraft.set(project().name); }}>
                      <Text>{label("重命名项目", "Rename project")}</Text>
                    </PanelAction>
                    <If when={project().status === "active"}>
                      <PanelAction onPress={() => { notice.set(null); error.set(null); archiveConfirm.set(true); }}>
                        <Text>{label("归档项目", "Archive project")}</Text>
                      </PanelAction>
                    </If>
                  </If>
                </View>
                <If when={renameDraft() !== null}>
                  <PanelInput accessibilityLabel={label("项目名称", "Project name")} value={renameDraft() ?? ""} readonly={writing()}
                    onChange={({ value }) => renameDraft.set(value)} />
                  <View class="flex-row flex-wrap gap-2">
                    <PanelAction disabled={writing() || !renameDraft()?.trim() || renameDraft()?.trim() === project().name}
                      onPress={() => void change(project(), "rename")}><Text>{label("保存项目名称", "Save project name")}</Text></PanelAction>
                    <PanelAction disabled={writing()} onPress={() => renameDraft.set(null)}><Text>{label("取消重命名", "Cancel rename")}</Text></PanelAction>
                  </View>
                </If>
                <If when={archiveConfirm()}>
                  <Text class="text-muted-foreground">{label("归档后项目将从活跃列表移除，成员名单和记忆会保留。", "Archiving removes this project from the active list and keeps its roster and memory.")}</Text>
                  <View class="flex-row flex-wrap gap-2">
                    <PanelAction tone="danger" disabled={writing()} onPress={() => void change(project(), "archive")}><Text class="text-destructive">{label("确认归档", "Confirm archive")}</Text></PanelAction>
                    <PanelAction disabled={writing()} onPress={() => archiveConfirm.set(false)}><Text>{label("取消归档", "Cancel archive")}</Text></PanelAction>
                  </View>
                </If>
              </View>}
            </If>
          </View>
        </Scroll>
      }>{(project) => <View class="min-h-0 min-w-0 flex-1 gap-2">
        <If when={section() === "room"} else={
          <PanelAction class="self-start" onPress={() => {
            if (section() === "members") void show(project().id);
            else section.set(null);
          }}><Text>{label("项目概览", "Project overview")}</Text></PanelAction>
        }>
          <Text role="header" accessibilityLevel={2} class="font-semibold text-foreground">{project().name}</Text>
          <If when={props.chatAvailable() ? room() : null} else={
            <View class="gap-2">
              <Text class="text-muted-foreground">{label("对话暂不可用。", "Chat is unavailable.")}</Text>
              <PanelAction tone="quiet" class="self-start" onPress={closeRoom}><Text>{label("返回项目", "Back to project")}</Text></PanelAction>
            </View>
          }>
            {(target) => props.renderRoom(target(), roomDraft, closeRoom, projectUnavailable)}
          </If>
        </If>
        <If when={section() === "workspace"}><ProjectWorkspace sdk={sdk} projectId={project().id} chinese={props.chinese} /></If>
        <If when={section() === "members"}>
          <ProjectMembers sdk={sdk} chinese={props.chinese} projectId={project().id} ownerId={project().owner_user_id}
            manageable={project().manageable} onUnavailable={projectUnavailable} />
        </If>
        <If when={section() === "workspace-settings"}>
          <Scroll class="flex-1" style={{ minHeight: 0 }}>
            <ProjectWorkspaceSettings sdk={sdk} chinese={props.chinese} projectId={project().id} workspacePath={project().workspace_path}
              onUnavailable={projectUnavailable} onSaved={(path) => {
                section.set(null);
                overview.set({ ...project(), workspace_path: path });
                notice.set(path === null ? label("已解除工作区文件夹绑定。", "Workspace folder unbound.")
                  : label("工作区文件夹已保存。", "Workspace folder saved."));
              }} />
          </Scroll>
        </If>
        <If when={section() === "channels"}>
          <ProjectChannels sdk={sdk} chinese={props.chinese} projectId={project().id} canWrite={project().manageable} onUnavailable={projectUnavailable} />
        </If>
        <If when={section() === "memory"}>
          <ProjectMemory sdk={sdk} chinese={props.chinese} projectId={project().id} onUnavailable={projectUnavailable} />
        </If>
        <If when={section() === "board"}>
          <ProjectBoard sdk={sdk} chinese={props.chinese} projectId={project().id} onUnavailable={projectUnavailable} />
        </If>
      </View>}</If>
    </View>
  );
}
