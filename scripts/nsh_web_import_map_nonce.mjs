import { readdir, readFile, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

const root = process.argv[2];
const marker = '__ALEPH_NSH_IMPORT_MAP_NONCE__';

async function rewrite(path, pattern, replacement) {
  const contents = await readFile(path, 'utf8');
  if ([...contents.matchAll(pattern)].length !== 1) {
    throw new Error(`Expected one NSH CSP integration point in ${path}`);
  }
  await writeFile(path, contents.replace(pattern, replacement));
  await Promise.all(['br', 'gz'].map(extension => rm(`${path}.${extension}`, { force: true })));
}

const entries = await readdir(root, { withFileTypes: true });
const runtime = entries.filter(entry => entry.isDirectory() && /^browser\.[a-f0-9]+$/.test(entry.name));
if (runtime.length !== 1) throw new Error('Expected one packaged NSH browser runtime');

// NSH 0.8 inserts its import map in the app's iframe. Read the nonce from
// the entry script in the host document, before app code can run.
await rewrite(join(root, runtime[0].name, 'runtime.js'),
  /n\.type=`importmap`,n\.textContent=JSON\.stringify\(t\)/g,
  'n.type=`importmap`,n.nonce=document.querySelector("script[data-aleph-nsh-entry]")?.nonce??"",n.textContent=JSON.stringify(t)');
await rewrite(join(root, 'index.html'), /<script type="module" src="nsh-start\.[a-f0-9]+\.js"/g,
  entry => `${entry} data-aleph-nsh-entry nonce="${marker}"`);
