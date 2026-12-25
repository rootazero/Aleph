import { resolveMessage, type Translator } from "../../i18n";
import { cleanup, Scroll, signal, Text, View } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { ComposerDirectoryBrowser } from "./ComposerDirectoryBrowser";
import type { createSessionDirectory, DirectoryChoice } from "./directory";
import { PanelAction, PanelStatus } from "../../ui";
import { ComposerChoice, ComposerPopover, ComposerTool, composerTrigger, type ComposerToolDisplay } from "./ComposerPopover";

type ProjectChoice = { id: string; name: string; workspace_path?: string | null };

export function DirectoryStatus(props: {
  state: ReturnType<typeof createSessionDirectory>;
  draftPath: string | null;
  defaultInMenu: boolean;
  t: Translator;
  disabled: boolean;
}) {
  const current = () => props.state.snapshot();
  const visiblePath = () => props.defaultInMenu && !props.state.showDefaultPath() && !props.state.busy() && !props.state.correction()
    ? undefined : props.draftPath ?? current()?.cwd;
  return <>
    <If when={props.state.busy() && !current()}>
      <PanelStatus message={props.t("chat.panel.directory_refreshing_working_directory")} />
    </If>
    <If when={visiblePath()}>{(path) => <View class="flex-row items-center gap-2">
      <Text class="text-xs text-muted-foreground">{props.draftPath ? props.t("chat.panel.directory_core_host_checked_on_send") : props.t("chat.panel.directory_core_host")}</Text>
      <Text class="flex-1 truncate text-xs text-foreground" accessibilityLabel={path()}>{path()}</Text>
    </View>}</If>
    <If when={props.state.recentsFailed()}>
      <PanelStatus message={props.t("chat.panel.directory_folder_switched_could_not_save_it")} />
    </If>
    <If when={current()?.state === "restricted"}>
      <PanelStatus error message={props.t("chat.panel.directory_directory_access_restricted")} />
    </If>
    <If when={current()?.state === "unavailable"}>
      <PanelStatus error message={props.t("chat.panel.directory_directory_unavailable_choose_another_folder_or")} />
    </If>
    <If when={props.state.correction()}>{(issue) => <View class="gap-1">
      <PanelStatus error={!issue().creating} message={resolveMessage(props.t, issue().message)} />
      <If when={issue().confirmation && issue().target}>{(path) => <View class="gap-1">
        <Text class="text-xs text-foreground">{path()}</Text>
        <PanelAction class="self-start" disabled={props.disabled} label={props.t("chat.panel.directory_confirm_create_folder")}
          onPress={() => void props.state.request({ action: "create", path: path(), confirmation: issue().confirmation! }, issue().command)} />
      </View>}</If>
      <Scroll class="max-h-32" scrollbar>
        <Each of={issue().suggestions ?? []}>{(path) => <ComposerChoice title={path()} disabled={props.disabled}
          onPress={() => void props.state.request({ action: "switch", path: path() }, issue().command)} />}</Each>
      </Scroll>
    </View>}</If>
  </>;
}

export function ComposerProjects(props: {
  toolDisplay?: ComposerToolDisplay;
  sdk: PanelSdk;
  t: Translator;
  workingDirectory: {
    selected: string | null | undefined;
    defaultPath?: string;
    draft: boolean;
    select: (choice: DirectoryChoice) => void;
    disabled: boolean;
  };
}) {
  const trigger = composerTrigger();
  const opened = signal(false);
  const menu = signal<"folders" | "existing" | "new" | "projects">("folders");
  const browserMode = () => {
    const mode = menu();
    return mode === "existing" || mode === "new" ? mode : null;
  };
  const projects = signal<ProjectChoice[] | null>(null);
  const failed = signal(false);
  const navigationFailed = signal(false);
  let generation = 0;
  cleanup(() => { generation += 1; });

  const directory = () => props.workingDirectory;
  const projectMode = () => menu() === "projects";
  const choices = () => projectMode() ? projects() : projects()?.filter((project) =>
    typeof project.workspace_path === "string" && project.workspace_path.length > 0);
  async function load() {
    const request = ++generation;
    projects.set(null);
    failed.set(false);
    try {
      const result = await props.sdk.invoke("projects.list") as { projects?: ProjectChoice[] } | null;
      if (request !== generation || !props.sdk.active()) return;
      if (!Array.isArray(result?.projects)) throw new Error("Invalid project list");
      projects.set(result.projects);
    } catch {
      if (request === generation && props.sdk.active()) failed.set(true);
    }
  }

  function change(next: boolean) {
    opened.set(next);
    menu.set("folders");
    navigationFailed.set(false);
    if (next) void load();
    else generation += 1;
  }

  function navigate(project?: ProjectChoice) {
    if (!props.sdk.navigate("aleph:projects", project ? { project_id: project.id } : undefined)) {
      navigationFailed.set(true);
    }
  }

  function selectDirectory(choice: DirectoryChoice) {
    if (directory().disabled) return;
    directory().select(choice);
    change(false);
  }

  const defaultChoice = () => <ComposerChoice title={props.t("chat.panel.agent_directory")}
    description={directory().defaultPath ? `${props.t("chat.panel.directory_core_host")} · ${directory().defaultPath}` : undefined}
    selected={directory().selected === null} disabled={directory().disabled} onPress={() => selectDirectory({ action: "reset" })} />;

  return (
    <ComposerPopover selector returnFocus={trigger.current} open={opened()} change={change} trigger={
      <ComposerTool buttonRef={trigger.ref} display={props.toolDisplay} icon="projects" label={props.t("chat.panel.directory_choose_working_directory")}
        value={props.t("chat.panel.directory_working_directory")} description={directory().selected ?? undefined}>
        <PanelAction ref={trigger.ref} class="self-start"
          accessibilityLabel={props.t("chat.panel.directory_choose_working_directory")}
          accessibilityDescription={directory().selected ?? undefined}>
          <Text class="text-xs text-foreground">{props.t("chat.panel.directory_working_directory")}</Text>
        </PanelAction>
      </ComposerTool>
    }>
      <If when={browserMode()} else={
        <View class="gap-1">
          <If when={projectMode()} else={
            <If when={directory().defaultPath} else={defaultChoice()}>
              <Scroll class="max-h-32" scrollbar>{defaultChoice()}</Scroll>
            </If>
          }>
            <ComposerChoice title={props.t("chat.panel.directory_back_to_working_directory_choices")} onPress={() => menu.set("folders")} />
            <ComposerChoice title={props.t("chat.panel.directory_all_projects")} onPress={() => navigate()} />
          </If>
          <Scroll class="max-h-48" scrollbar>
            <Each of={choices() ?? []} key={(project) => project.id}>
              {(project) => <ComposerChoice accessibilityLabel={`${projectMode()
                ? props.t("chat.panel.directory_open_project") : props.t("chat.panel.directory_use_working_directory")}${project().name}`}
                title={project().name} description={projectMode() ? undefined : project().workspace_path ?? undefined}
                selected={!projectMode() && directory().selected === project().workspace_path}
                disabled={!projectMode() && directory().disabled}
                onPress={() => {
                  const choice = project();
                  if (projectMode()) navigate(choice);
                  else if (choice.workspace_path) selectDirectory({ action: "switch", path: choice.workspace_path });
                }} />}
            </Each>
          </Scroll>
          <If when={failed()}>
            <PanelAction class="self-start" onPress={() => void load()} label={props.t("chat.panel.directory_could_not_load_projects_retry")} />
          </If>
          <If when={!failed() && projects() === null}><PanelStatus message={props.t("chat.panel.directory_loading_projects")} /></If>
          <If when={choices()?.length === 0}><PanelStatus message={projectMode()
            ? props.t("chat.panel.directory_no_projects_are_available")
            : props.t("chat.panel.directory_no_projects_have_a_working_directory")} /></If>
          <If when={navigationFailed()}><PanelStatus error message={props.t("chat.panel.directory_the_projects_module_is_unavailable")} /></If>
          <If when={!projectMode()}><View class="gap-1">
            <ComposerChoice title={props.t("chat.panel.directory_use_an_existing_folder")} disabled={directory().disabled}
              onPress={() => menu.set("existing")} />
            <ComposerChoice title={props.t("chat.panel.directory_new_blank")} disabled={directory().disabled}
              onPress={() => menu.set("new")} />
            <ComposerChoice title={props.t("chat.panel.directory_open_projects")} onPress={() => menu.set("projects")} />
          </View></If>
        </View>
      }>{(mode) => <ComposerDirectoryBrowser sdk={props.sdk} t={props.t} mode={mode()}
        draft={directory().draft} disabled={directory().disabled}
        back={() => menu.set("folders")} select={selectDirectory} />}</If>
    </ComposerPopover>
  );
}
