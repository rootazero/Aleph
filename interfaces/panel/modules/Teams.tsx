import { batch, cleanup, List, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../shell/sdk";

const BOARD_CHECK_MS = 10_000;

type Team = { id: string; name: string };
type Task = { id: string; subject: string; status: string };
type Observation =
  | { status: "snapshot"; cursor: string; tasks: Task[]; truncated: boolean }
  | { status: "unchanged"; cursor: string }
  | { status: "resync_required" | "unavailable" };

export function Teams({ sdk }: { sdk: PanelSdk }) {
  const teams = signal<Team[] | null>(null);
  const selected = signal<Team | null>(null);
  const tasks = signal<Task[] | null>(null);
  const truncated = signal(false);
  const error = signal<string | null>(null);
  let reading = false;
  let pending = false;
  let checking: ReturnType<typeof setTimeout> | undefined;

  function open(team: Team | null) {
    if (selected()?.id === team?.id) return;
    batch(() => {
      selected.set(team);
      tasks.set(null);
      truncated.set(false);
      error.set(null);
    });
    if (!team || sdk.observationPosition()?.target !== team.id) sdk.rememberObservation(null);
    clearTimeout(checking);
    if (team) void loadBoard();
  }

  async function loadTeams() {
    try {
      const reply = await sdk.invoke("teams.list") as { teams?: Team[] };
      if (!Array.isArray(reply?.teams)) throw new Error("Unable to read teams.");
      teams.set(reply.teams);
      error.set(null);
      const remembered = sdk.observationPosition();
      if (remembered) {
        const team = reply.teams.find((item) => item.id === remembered.target);
        if (team) open(team);
        else sdk.rememberObservation(null);
      }
    } catch {
      if (sdk.active()) error.set("Unable to read teams.");
    }
  }

  async function loadBoard() {
    const team = selected();
    if (!team) return;
    clearTimeout(checking);
    if (reading) {
      pending = true;
      return;
    }
    reading = true;
    const current = () => sdk.active() && selected() === team;
    const position = sdk.observationPosition();
    const cursor = position?.target === team.id ? position.cursor : null;
    const read = async (after: string | null) => {
      const reply = await sdk.invoke("teams.list_tasks", {
        team_id: team.id,
        observation: after ? { cursor: after } : {},
      }) as { observation?: Observation };
      return reply?.observation;
    };
    try {
      let board = await read(cursor);
      if (!current()) return;
      if (cursor && (board?.status === "resync_required" || (board?.status === "unchanged" && tasks() === null))) {
        sdk.rememberObservation(null);
        tasks.set(null);
        board = await read(null);
        if (!current()) return;
      }
      if (board?.status !== "snapshot" && board?.status !== "unchanged") {
        throw new Error("Task observation is unavailable.");
      }
      if (typeof board.cursor !== "string" || !board.cursor ||
          (board.status === "snapshot" ? !Array.isArray(board.tasks) : tasks() === null)) {
        throw new Error("Unable to read task status.");
      }
      sdk.rememberObservation({ target: team.id, cursor: board.cursor });
      batch(() => {
        if (board.status === "snapshot") {
          tasks.set(board.tasks);
          truncated.set(board.truncated);
        }
        error.set(null);
      });
    } catch (failure) {
      if (!current()) return;
      sdk.rememberObservation(null);
      batch(() => {
        tasks.set(null);
        truncated.set(false);
        error.set(failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND
          ? "This team is no longer available." : "Unable to read task status.");
      });
    } finally {
      reading = false;
      if (pending) {
        pending = false;
        if (sdk.active()) void loadBoard();
      } else if (current()) {
        checking = setTimeout(() => void loadBoard(), BOARD_CHECK_MS);
      }
    }
  }

  sdk.on("team.", (event) => {
    const team = selected();
    if (team && event.topic.startsWith(`team.${team.id}.task.`)) void loadBoard();
  });
  sdk.on("connection.", (event) => {
    if (event.topic === "connection.stale" || event.topic === "connection.warning") void loadBoard();
  });
  cleanup(() => clearTimeout(checking));
  void loadTeams();

  return (
    <View class="flex-1 gap-3 p-4">
      <If when={selected()} else={
        <List each={teams() ?? []} keyExtractor={(team) => team.id} class="flex-1"
          empty={<Text class="text-muted-foreground">{teams() ? "No teams" : error() ?? "Loading teams…"}</Text>}>
          {(team) => <Button onPress={() => open(team())} accessibilityLabel={`Open team ${team().name}`}>
            <Text class="text-foreground">{team().name}</Text>
          </Button>}
        </List>
      }>
        {(team) => <View class="flex-1 gap-3">
          <View class="flex-row items-center gap-3">
            <Button onPress={() => { open(null); void loadTeams(); }}><Text>All teams</Text></Button>
            <Text class="flex-1 text-foreground">{team().name}</Text>
            <Button onPress={() => void loadBoard()}><Text>Refresh tasks</Text></Button>
          </View>
          <If when={truncated()}><Text class="text-muted-foreground">Showing a limited task list.</Text></If>
          <List each={tasks() ?? []} keyExtractor={(task) => task.id} class="flex-1"
            empty={<Text class="text-muted-foreground">{tasks() ? "No tasks" : error() ?? "Loading tasks…"}</Text>}>
            {(task) => <View class="flex-row justify-between gap-3 px-2 py-2">
              <Text class="flex-1 text-foreground">{task().subject}</Text>
              <Text class="text-muted-foreground">{task().status.replaceAll("_", " ")}</Text>
            </View>}
          </List>
        </View>}
      </If>
    </View>
  );
}
