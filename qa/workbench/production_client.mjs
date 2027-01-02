// Supply the browser transport and route the NSH binding to the real Rust model.
import { readFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { registerHooks } from 'node:module';
import { pathToFileURL } from 'node:url';
import WebSocket from 'ws';
import { transformSync } from 'esbuild';
import { setTimeout as sleep } from 'node:timers/promises';

const input = JSON.parse(readFileSync(0, 'utf8'));
const { source, modern, model, desktop } = input.client;
const panel = `${source}/interfaces/panel`;

const catalog = {};
function observe(offered, granted) {
  if (input.client.catalog_version === undefined) return;
  const select = features => features.filter(name => name.startsWith('workspace_catalog_v'));
  catalog.offered = select(offered);
  catalog.granted = select(granted);
  if (input.client.apps !== undefined) {
    const relevant = name => ['live_events', 'workspace_v1', 'workspace_apps_v1'].includes(name) || name.startsWith('workspace_catalog_v');
    catalog.apps_offer = offered.filter(relevant);
    catalog.apps_grant = granted.filter(relevant);
  }
}

function probe(executable, test, data) {
  const output = execFileSync(executable, [test, '--nocapture'], {
    input: JSON.stringify(data), encoding: 'utf8', timeout: 30000,
    env: { ...process.env, QA_IPC: input.endpoint },
  });
  if (input.client.catalog_version !== undefined && test === 'workbench_desktop_probe') {
    observe(...JSON.parse(output.match(/^CATALOG (.+)$/m)[1]));
  }
  return JSON.parse(output.match(/^PROBE (.+)$/m)[1]);
}

async function web() {
  const { createHost } = await import(pathToFileURL(`${panel}/web/host.js`));
  const { origin, cookie, certificate } = input;
  const host = await createHost({ hostEvent() {} }, {
    location: new URL(`${origin}/v1/panel/`),
    WebSocket: class extends WebSocket {
      constructor(url, protocol) {
        super(url, protocol, { origin, ca: readFileSync(certificate), headers: { Cookie: cookie } });
        if (input.client.catalog_version !== undefined) {
          this.once('message', bytes => observe(this.offer, JSON.parse(Buffer.from(bytes).subarray(4)).result.features));
        }
      }
      send(bytes, ...args) {
        if (input.client.catalog_version !== undefined && !this.offer) {
          this.offer = JSON.parse(Buffer.from(bytes).subarray(4)).params.features;
        }
        return super.send(bytes, ...args);
      }
    },
  });
  for (let n = 0; n < 200; n++) {
    const state = await host.call('aleph.connection');
    if (state.state === 'connected') {
      const reply = await host.call('aleph.rpc', { method: 'panel.capabilities.snapshot', params: {} });
      await host.call('aleph.disconnect', null);
      if (!reply.result) throw new Error('Web snapshot failed');
      return { state, snapshot: reply.result };
    }
    await sleep(50);
  }
  throw new Error('Web Host did not connect');
}

const PanelModel = { view: (snapshot, _stored, connection) => probe(model, 'workbench_model_probe', { snapshot, connection }) };
globalThis.PanelModel = PanelModel;
// Load the actual TS modules without the graphical NSH runner.
registerHooks({
  resolve(specifier, context, next) {
    if (specifier === 'aleph/panel') return { url: 'data:text/javascript,export const PanelModel = globalThis.PanelModel', shortCircuit: true };
    return next(specifier === './sdk' ? './sdk.ts' : specifier, context);
  },
  load(url, context, next) {
    if (url.endsWith('/web/host.js') || url.endsWith('/web/i18n.generated.js')) return { format: 'module', source: readFileSync(new URL(url)), shortCircuit: true };
    if (url.endsWith('.ts')) {
      const { code: source } = transformSync(readFileSync(new URL(url), 'utf8'), { loader: 'ts' });
      return { format: 'module', source, shortCircuit: true };
    }
    return next(url, context);
  },
});
const { state, snapshot } = input.endpoint ? probe(desktop, 'workbench_desktop_probe', {}) : await web();
const { readConnection } = await import(pathToFileURL(`${panel}/shell/panelRpc.ts`));
const connection = readConnection(state);
if (input.client.apps !== undefined) {
  // Older hosts omit this field. readConnection omits false even on a current host.
  const raw = state.workspace_apps_v1;
  if (typeof raw !== 'boolean' && !(input.client.apps === false && raw === undefined)) {
    throw new Error('Missing or invalid workspace_apps_v1 host observation');
  }
  catalog.workspace_apps_v1 = connection.workspace_apps_v1 === true;
  if (catalog.workspace_apps_v1 !== (raw === true)) throw new Error('Inconsistent workspace_apps_v1');
}
const view = modern
  ? (await import(pathToFileURL(`${panel}/shell/view.ts`))).projectPanelView(snapshot, null, connection, 0)
  : PanelModel.view(snapshot, null);
console.log(JSON.stringify({
  ...catalog, state: connection.state, negotiated: connection.workspace_v1, native: connection.native_browser_workspace,
  tray: connection.workspace_tray, error: view.projectionError,
  wire: snapshot.declarations.filter(row => row.descriptor.slot === 'workspace').map(row => row.descriptor.view_id),
  sheetPermissions: (view.workspace ?? []).find(row => row.id === "sheet")?.permissions,
  workspace: Object.fromEntries((view.workspace ?? []).map(row => [row.id, row.status])),
}));
