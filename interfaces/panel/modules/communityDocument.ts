// The document carries only the bridge and mount roots. Published source
// arrives as data after the parent verifies the complete module digest.
export const communityDocument = String.raw`<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="referrer" content="no-referrer">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline' blob:; style-src 'unsafe-inline'; img-src data: blob:; form-action 'none'; base-uri 'none'; object-src 'none'">
<style>body{margin:0;font-family:system-ui,sans-serif;color:var(--foreground);background:var(--background)}main{display:flex;gap:.5rem}#content{flex:1;min-width:0}#sidebar:empty{display:none}input,button,select,textarea{font:inherit}</style>
</head><body><main><aside id="sidebar"></aside><section id="content" tabindex="-1"></section></main>
<script>
(() => {
  const send = (value) => window.nsh.postMessage(JSON.stringify(value));
  const pending = new Map();
  const subscriptions = new Map();
  const chunks = [];
  let disposed = false;
  let started = false;
  let handle;
  let next = 0;
  let context;

  const themeTokens = ['background', 'foreground', 'primary', 'primary-foreground',
    'card', 'card-foreground', 'muted', 'muted-foreground', 'border', 'ring',
    'sidebar', 'sidebar-foreground', 'radius'];
  const applyTheme = (theme) => {
    context.theme = theme;
    const root = document.documentElement;
    root.style.colorScheme = theme.scheme;
    root.style.fontSize = String(theme.fontScale * 100) + '%';
    root.dataset.theme = theme.mode;
    for (const name of themeTokens) {
      const value = theme.palette[name];
      if (typeof value === 'string') root.style.setProperty('--' + name, value);
    }
    window.dispatchEvent(new Event('panelthemechange'));
  };

  const sync = (value) => {
    if (value && typeof value.then === 'function') {
      Promise.resolve(value).catch(() => {});
      throw Error('The Panel module must return synchronously');
    }
    return value;
  };
  const ask = (kind, body) => {
    if (disposed || pending.size >= 32) return Promise.reject(Error('Panel module unavailable'));
    const id = ++next;
    return new Promise((resolve, reject) => {
      pending.set(id, { resolve, reject });
      send({ kind, id, ...body });
    });
  };
  const subscribe = async (topic) => {
    const id = ++next;
    const events = [];
    subscriptions.set(id, events);
    try { await ask('subscribe', { topic, subscription: id }); }
    catch (error) { subscriptions.delete(id); throw error; }
    return Object.freeze({
      coverageEpoch: () => String(context.epoch),
      drain: () => events.splice(0),
      dispose: () => {
        if (subscriptions.delete(id) && !disposed) send({ kind: 'unsubscribe', subscription: id });
      },
    });
  };
  const dispose = () => {
    if (disposed) return;
    disposed = true;
    for (const call of pending.values()) call.reject(Error('Panel module disposed'));
    pending.clear();
    subscriptions.clear();
    chunks.length = 0;
    try { if (handle) sync(handle.unmount()); }
    catch { send({ kind: 'failed' }); }
    handle = undefined;
  };
  const mount = async () => {
    const url = URL.createObjectURL(new Blob(chunks.splice(0), { type: 'text/javascript' }));
    try {
      const module = await import(url);
      if (typeof module.default === 'function') await module.default();
      if (disposed) return;
      const description = sync(module.describe());
      if (!description || typeof description !== 'object' || Array.isArray(description) || typeof module.mount !== 'function') {
        throw Error('Invalid Panel module description');
      }
      await ask('describe', { description });
      if (disposed) return;
      const sdk = Object.freeze({
        invoke: (method, params) => ask('invoke', { method, params }),
        subscribe,
        subscribeTerminal: subscribe,
        connection: () => ({ connected: !disposed, epoch: context.epoch }),
        navigate: (key) => { if (!disposed) send({ kind: 'navigate', key }); },
        theme: () => ({ ...context.theme, palette: { ...context.theme.palette } }),
        locale: () => document.documentElement.lang,
      });
      const content = document.getElementById('content');
      const mounted = sync(module.mount(document.getElementById('sidebar'), content, sdk));
      if (typeof mounted?.unmount !== 'function') throw Error('Invalid Panel module mount');
      handle = mounted;
      content.focus();
      send({ kind: 'mounted' });
    } catch {
      dispose();
      send({ kind: 'failed' });
    } finally {
      URL.revokeObjectURL(url);
    }
  };

  addEventListener('message', (event) => {
    if (disposed || typeof event.data !== 'string' || (parent !== window && event.source !== parent)) return;
    let value;
    try { value = JSON.parse(event.data); } catch { return; }
    if (!value || typeof value !== 'object') return;
    if (value.kind === 'dispose') { dispose(); return; }
    if (value.kind === 'chunk' && !started) {
      chunks.push(Uint8Array.from(atob(value.data), (character) => character.charCodeAt(0)));
      return;
    }
    if (value.kind === 'start' && !started) {
      started = true;
      context = { epoch: value.context.epoch };
      applyTheme(value.context.theme);
      void mount();
      return;
    }
    if (value.kind === 'theme' && started) { applyTheme(value.theme); return; }
    if (value.kind === 'reply') {
      const call = pending.get(value.id);
      if (!call) return;
      pending.delete(value.id);
      if (value.error) call.reject(Error(value.error));
      else call.resolve(value.result);
      return;
    }
    if (value.kind === 'event') {
      const events = subscriptions.get(value.subscription);
      if (!events) return;
      if (events.length === 64) events.shift();
      events.push(value.event);
    }
  });
  addEventListener('pagehide', dispose, { once: true });
  send({ kind: 'ready' });
})();
</script></body></html>`;
