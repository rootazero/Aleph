import type { Density } from "../shell/prefs";
import { type Translator, type MessageRef, messageSignal } from "../i18n";
import { batch, cleanup, effect, horizontalSizeClass, Scroll, signal, Text, untracked, View, type JSX, type Signal } from "nsh";
import type { SetWorkbenchSidebarContent } from "../shell/Shell";
import { NavigationRow, PANEL_PAGE_BODY, PanelAction, PanelDialog, PanelEmpty, PanelHeading, PanelInput, PanelRow, PanelSection, PanelStatus } from "../ui";
import { type PanelSdk, type ProjectRoom, RpcError } from "../shell/sdk";
import { ProjectChannels } from "./ProjectChannels";
import { ProjectMembers } from "./ProjectMembers";
import { ProjectMemory } from "./ProjectMemory";
import type { TaskMemory } from "./worktrees/memory";
import { Workbench } from "./worktrees/Workbench";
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
  density?: () => Density;
  sdk: PanelSdk;
  t: Translator;
  chatAvailable: () => boolean;
  terminalAvailable?: () => boolean;
  taskMemory?: (project: string) => TaskMemory;
  setSidebarContent?: SetWorkbenchSidebarContent;
  renderRoom: (room: ProjectRoom, draft: Signal<string>, back: () => void, unavailable: () => void) => JSX.Element;
}) {
  const { sdk } = props;
  const projects = signal<Project[] | null>(null);
  const projectId = signal<string | null>(null);
  const overview = signal<Project | null>(null);
  const section = signal<"room" | "tasks" | "workspace" | "members" | "workspace-settings" | "channels" | "memory" | "board" | null>(null);
  const room = signal<ProjectRoom | null>(null);
  const roomDraft = signal("");
  let draftRoomKey: string | null = null;
  const openingRoom = signal(false);
  let roomRequest = 0;
  const createDraft = signal<string | null>(null);
  const renameDraft = signal<string | null>(null);
  const archiveConfirm = signal(false);
  const writing = signal(false);
  const notice = messageSignal(props.t);
  const loading = signal(false);
  const error = messageSignal(props.t);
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

  async function show(id: string | null, confirmed?: MessageRef, preserveView = false) {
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
      notice.set(confirmed ?? "");
      writing.set(false);
      if (!id && !props.setSidebarContent) projects.set(null);
    }
    error.set("");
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
        error.set(id ? { key: "projects.panel.the_project_could_not_be_loaded", args: undefined }
          : { key: "projects.panel.projects_could_not_be_loaded", args: undefined });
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
    notice.set("");
    error.set("");
    try {
      const { project } = await sdk.invoke("projects.create", { name }) as { project: Project };
      if (!current()) return;
      if (!project.id || project.name !== name) throw new Error("Unexpected project create result");
      await show(project.id, { key: "projects.panel.project_created", args: undefined });
      if (props.setSidebarContent && projectId() === project.id && sdk.active()) void loadDirectory();
    } catch {
      if (!current()) return;
      createDraft.set(null);
      projects.set(null);
      error.set({ key: "projects.panel.project_creation_could_not_be_confirmed_refresh_projects_before_retrying", args: undefined });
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
    notice.set("");
    error.set("");
    try {
      const result = await sdk.invoke("projects.room_session", { id: project.id }) as { id: string; session_key: string };
      if (!current()) return;
      if (result.id !== project.id || typeof result.session_key !== "string" || !result.session_key || !props.chatAvailable()) {
        error.set({ key: "projects.panel.unable_to_open_the_project_conversation", args: undefined });
        return;
      }
      if (draftRoomKey !== result.session_key) roomDraft.set("");
      draftRoomKey = result.session_key;
      batch(() => {
        room.set({ room_project_id: result.id, session_key: result.session_key, roomGeneration: request, current });
        section.set("room");
      });
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === -32009) projectUnavailable();
      else error.set({ key: "projects.panel.unable_to_open_the_project_conversation", args: undefined });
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
    notice.set("");
    error.set("");
    try {
      if (action === "archive") {
        const result = await sdk.invoke("projects.archive", { id: project.id }) as { id: string; status: string };
        if (!current()) return;
        if (result.id !== project.id || result.status !== "archived") {
          throw new Error("Unexpected project archive result");
        }
        await show(null, { key: "projects.panel.project_archived", args: undefined });
      } else {
        const result = await sdk.invoke("projects.rename", { id: project.id, name }) as { project: Project };
        if (!current()) return;
        if (result.project.id !== project.id || result.project.name !== name) {
          throw new Error("Unexpected project rename result");
        }
        overview.set(result.project);
        projects.update((rows) => rows?.map((row) => row.id === project.id ? result.project : row) ?? null);
        notice.set({ key: "projects.panel.project_name_saved", args: undefined });
      }
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === -32009) {
        projectUnavailable();
      } else if (failure instanceof RpcError && failure.code === -32008) {
        overview.set({ ...project, manageable: false });
        error.set({ key: "projects.panel.core_refused_the_change_project_management_access_is_required", args: undefined });
      } else {
        error.set({ key: "projects.panel.the_change_could_not_be_confirmed_refresh_the_project_before", args: undefined });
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
    if (projectId()) props.taskMemory?.(projectId()!).revoke();
    overview.set(null);
    resetRoom();
    section.set(null);
    error.set({ key: "projects.panel.this_project_is_unavailable", args: undefined });
  }

  const intent = sdk.intent(), requestedProject = intent?.project_id;
  let taskTarget = typeof intent?.worktree_id === "string" && typeof intent.session_key === "string"
    ? { id: intent.worktree_id, session: intent.session_key } : undefined;
  function takeTaskTarget(id: string) {
    if (id !== requestedId) return;
    const target = taskTarget;
    taskTarget = undefined;
    return target;
  }
  const requestedId = typeof requestedProject === "string" && requestedProject ? requestedProject : null;
  if (requestedId && props.setSidebarContent) void loadDirectory();
  void show(requestedId).then(() => {
    if (sdk.active() && requestedId && taskTarget && overview()?.id === requestedId && !section()) section.set("tasks");
  });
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

  const sidebar = () => horizontalSizeClass() !== "compact" && props.setSidebarContent;
  const emptyDesktop = () => !!sidebar() && !projectId() && projects()?.length === 0 && !directoryError();
  const creation = (main: boolean) => <If when={createDraft() === null} else={
    <PanelSection>
      <PanelInput autoFocus accessibilityLabel={props.t("projects.panel.new_project_name")} value={createDraft() ?? ""} readonly={writing()}
        onChange={({ value }) => createDraft.set(value)} />
      <PanelRow>
        <PanelAction tone="primary" disabled={writing() || !createDraft()?.trim()} onPress={() => void create()}
          label={props.t("projects.panel.create_project")} />
        <PanelAction disabled={writing()} onPress={() => createDraft.set(null)} label={props.t("projects.panel.cancel_creation")} />
      </PanelRow>
    </PanelSection>
  }>
    <PanelAction class={main ? "self-center" : "self-start"} tone={main ? "primary" : "neutral"}
      testID={main ? "projects-empty-create" : undefined} disabled={loading() || writing() || projects() === null}
      onPress={() => {
        if (projectId()) void show(null);
        error.set("");
        notice.set("");
        createDraft.set("");
      }} label={props.t("projects.panel.new_project")} />
  </If>;
  const directory = () => <View class="gap-2">
    <If when={!emptyDesktop()}>{creation(false)}</If>
    <If when={directoryError()}><PanelStatus error message={props.t("projects.panel.projects_could_not_be_loaded")} /></If>
    <If when={loading() && projects() === null && !projectId()}><PanelStatus message={props.t("projects.panel.loading_projects")} /></If>
    <If when={!emptyDesktop() && projects()?.length === 0}><PanelEmpty text={props.t("projects.panel.no_visible_projects")} /></If>
    <View>
      <Each of={projects() ?? []} key={(project) => project.id}>
        {(project) => <NavigationRow density={props.density?.()} label={props.t("projects.panel.open_project_name", { name: String(project().name) })}
          selected={projectId() === project().id} disabled={writing() || createDraft() !== null} onPress={() => void show(project().id)}>
          <Text class="truncate text-sm text-foreground">{project().name}</Text>
        </NavigationRow>}
      </Each>
    </View>
  </View>;
  const refresh = () => <PanelAction tone="quiet" onPress={() => {
    if (projectId() && props.setSidebarContent) void loadDirectory();
    void show(projectId(), undefined, true);
  }} disabled={loading() || writing() || openingRoom()} label={props.t("projects.panel.refresh_projects")} />;

  effect(() => {
    const publish = sidebar();
    if (!publish) return;
    publish(() => <View role="navigation" testID="project-directory-sidebar" accessibilityLabel={props.t("projects.panel.project_directory")}
      class="min-h-0 flex-1 gap-2 px-2 pb-2">
      <View class="flex-row flex-wrap items-center justify-between gap-1 pl-2">
        <Text class="text-sm font-medium text-sidebar-foreground">{props.t("projects.panel.project_directory")}</Text>
        {refresh()}
      </View>
      <Scroll class="min-h-0 flex-1" scrollbar>{directory()}</Scroll>
    </View>);
    return () => publish(null);
  });

  return (
    <View class={PANEL_PAGE_BODY}>
      <PanelRow>
        <If when={projectId()}><PanelAction tone="quiet" disabled={writing()} onPress={() => void show(null)} label={props.t("projects.panel.all_projects")} /></If>
        <If when={!sidebar()}>{refresh()}</If>
      </PanelRow>
      <If when={loading() && projectId()}><PanelStatus message={props.t("projects.panel.loading_projects")} /></If>
      <If when={notice()}>{(message) => <PanelStatus message={message()} />}</If>
      <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
      <If when={section() ? overview() : null} else={
        <Scroll class="flex-1" contentClass={emptyDesktop() ? "grow items-center justify-center px-4 pb-8" : undefined} scrollbar>
          <View class={emptyDesktop() ? "w-full max-w-sm gap-4" : "gap-2"}>
            <If when={emptyDesktop()}>
              <View class="items-center">
                <PanelHeading level={1}>{createDraft() === null ? props.t("projects.panel.no_visible_projects") : props.t("projects.panel.new_project")}</PanelHeading>
              </View>
              {creation(true)}
            </If>
            <If when={!sidebar() && !projectId()}>{directory()}</If>
            <If when={overview()}>
              {(project) => <PanelSection>
                <PanelHeading level={2}>{project().name}</PanelHeading>
                <Text class="text-sm text-muted-foreground">{props.t("projects.panel.status")} · {project().status === "active" ? props.t("projects.panel.active")
                  : project().status === "archived" ? props.t("projects.panel.archived") : project().status}</Text>
                <Text class="text-sm tabular-nums text-muted-foreground">{props.t("projects.panel.members")} · {project().member_ids.length}</Text>
                <Text class="text-sm text-muted-foreground">{project().workspace_path ?? props.t("projects.panel.no_workspace_bound")}</Text>
                <PanelRow>
                  <PanelAction tone="primary" disabled={writing() || openingRoom() || !props.chatAvailable()} busy={openingRoom()}
                    onPress={() => void openRoom(project())} label={props.t("projects.panel.open_project_chat")} />
                  <If when={project().workspace_path && project().status === "active"}>
                    <PanelAction disabled={writing()} onPress={() => section.set("tasks")} label={props.t("projects.panel.development_tasks")} />
                  </If>
                  <PanelAction disabled={writing()} onPress={() => section.set("workspace")} label={props.t("projects.panel.open_workspace")} />
                  <PanelAction disabled={writing()} onPress={() => section.set("members")} label={props.t("projects.panel.open_project_members")} />
                  <PanelAction disabled={writing()} onPress={() => section.set("channels")} label={props.t("projects.panel.open_project_channels")} />
                  <PanelAction disabled={writing()} onPress={() => section.set("memory")} label={props.t("projects.panel.open_project_memory")} />
                  <PanelAction disabled={writing()} onPress={() => section.set("board")} label={props.t("projects.panel.open_project_board")} />
                  <If when={project().manageable && renameDraft() === null && !archiveConfirm()}>
                    <PanelAction disabled={writing()} onPress={() => section.set("workspace-settings")} label={props.t("projects.panel.workspace_settings")} />
                    <PanelAction onPress={() => { notice.set(""); error.set(""); renameDraft.set(project().name); }}
                      label={props.t("projects.panel.rename_project")} />
                    <If when={project().status === "active"}>
                      <PanelAction tone="danger" onPress={() => { notice.set(""); error.set(""); archiveConfirm.set(true); }}
                        label={props.t("projects.panel.archive_project")} />
                    </If>
                  </If>
                </PanelRow>
                <If when={renameDraft() !== null}>
                  <PanelInput accessibilityLabel={props.t("projects.panel.project_name")} value={renameDraft() ?? ""} readonly={writing()}
                    onChange={({ value }) => renameDraft.set(value)} />
                  <PanelRow>
                    <PanelAction tone="primary" disabled={writing() || !renameDraft()?.trim() || renameDraft()?.trim() === project().name}
                      onPress={() => void change(project(), "rename")} label={props.t("projects.panel.save_project_name")} />
                    <PanelAction disabled={writing()} onPress={() => renameDraft.set(null)} label={props.t("projects.panel.cancel_rename")} />
                  </PanelRow>
                </If>
                <If when={archiveConfirm()}>
                  <PanelDialog title={props.t("projects.panel.archive_project")}
                    cancel={{ label: props.t("projects.panel.cancel_archive"), run: () => archiveConfirm.set(false) }}
                    confirm={{ label: props.t("projects.panel.confirm_archive"), tone: "danger", disabled: writing(), run: () => change(project(), "archive") }}>
                    <Text class="text-sm text-muted-foreground">{props.t("projects.panel.archiving_removes_this_project_from_the_active_list_and_keeps")}</Text>
                  </PanelDialog>
                </If>
              </PanelSection>}
            </If>
          </View>
        </Scroll>
      }>{(project) => <View class="min-h-0 min-w-0 flex-1 gap-2">
        <If when={section() === "room"} else={
          <PanelAction class="self-start" onPress={() => {
            if (section() === "members") void show(project().id);
            else section.set(null);
          }} label={props.t("projects.panel.project_overview")} />
        }>
          <PanelHeading level={2}>{project().name}</PanelHeading>
          <If when={props.chatAvailable() ? room() : null} else={
            <View class="gap-2">
              <PanelStatus message={props.t("projects.panel.chat_is_unavailable")} />
              <PanelAction tone="quiet" class="self-start" onPress={closeRoom} label={props.t("projects.panel.back_to_project")} />
            </View>
          }>
            {(target) => props.renderRoom(target(), roomDraft, closeRoom, projectUnavailable)}
          </If>
        </If>
        <If when={section() === "tasks" && !props.taskMemory?.(project().id).isolated()}>
          <Workbench takeTarget={takeTaskTarget} projectId={project().id} sdk={sdk} t={props.t} manageable={project().manageable}
            memory={props.taskMemory?.(project().id)} terminalAvailable={props.terminalAvailable}
            renderRoom={props.renderRoom} chatAvailable={props.chatAvailable} />
        </If>
        <If when={section() === "workspace"}><ProjectWorkspace sdk={sdk} projectId={project().id} t={props.t} /></If>
        <If when={section() === "members"}>
          <ProjectMembers sdk={sdk} t={props.t} projectId={project().id} ownerId={project().owner_user_id}
            manageable={project().manageable} onUnavailable={projectUnavailable} />
        </If>
        <If when={section() === "workspace-settings"}>
          <Scroll class="flex-1" style={{ minHeight: 0 }}>
            <ProjectWorkspaceSettings sdk={sdk} t={props.t} projectId={project().id} workspacePath={project().workspace_path}
              onUnavailable={projectUnavailable} onSaved={(path) => {
                section.set(null);
                overview.set({ ...project(), workspace_path: path });
                notice.set(path === null ? { key: "projects.panel.workspace_folder_unbound", args: undefined }
                  : { key: "projects.panel.workspace_folder_saved", args: undefined });
              }} />
          </Scroll>
        </If>
        <If when={section() === "channels"}>
          <ProjectChannels sdk={sdk} t={props.t} projectId={project().id} canWrite={project().manageable} onUnavailable={projectUnavailable} />
        </If>
        <If when={section() === "memory"}>
          <ProjectMemory sdk={sdk} t={props.t} projectId={project().id} onUnavailable={projectUnavailable} />
        </If>
        <If when={section() === "board"}>
          <ProjectBoard sdk={sdk} t={props.t} projectId={project().id} onUnavailable={projectUnavailable} />
        </If>
      </View>}</If>
    </View>
  );
}
