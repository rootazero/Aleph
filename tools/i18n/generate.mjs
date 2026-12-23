import { generateJavascript, generateFixtureTests } from './javascript.mjs';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { parseArgs } from 'node:util';
import { generateRust } from './rust.mjs';
import { readCatalog } from './catalog.mjs';

const { values: { root, check } } = parseArgs({ options: {
  root: { type: 'string', default: process.cwd() },
  check: { type: 'boolean' },
} });
const catalog = readCatalog(root);
const { locales, keys, templates, rules } = catalog;
const index = {
  locales: locales.map(({ tag, published, pluralRule }) => ({
    tag, published, pluralRule,
    missing: Object.keys(keys).filter(key => !Object.hasOwn(templates[tag], key)),
  })),
  keys,
  rules: Object.keys(rules),
};
const fixtures = JSON.parse(readFileSync(new URL('./fixtures.json', import.meta.url), 'utf8'));
function selectKeys(include) {
  return { ...catalog, keys: Object.fromEntries(Object.entries(keys).filter(([key]) => include(key))) };
}
const fixtureKeys = new Set(fixtures.filter(f => !f.templates).map(f => f.key));
const web = selectKeys(key => key.startsWith('web.') || fixtureKeys.has(key));
const panel = selectKeys(key => key.startsWith('web.pair_') || (!key.startsWith('web.') && !key.startsWith('native.')));
const rust = selectKeys(key => /^channels\.panel\.(?:platform|field|help|placeholder|option)_/.test(key) ||
  (!key.startsWith('web.') && !key.startsWith('startup.') && !key.includes('.panel.')));
// NSH evaluates web.host as a single module without a relative import loader.
const hostPath = 'interfaces/panel/web/host.js';
const hostImport = 'import { createTranslator, resolveLocale } from "./i18n.generated.js";';
const host = existsSync(join(root, hostPath)) ? readFileSync(join(root, hostPath), 'utf8').replaceAll('\r\n', '\n') : null;
if (host !== null && !host.startsWith(hostImport)) throw new Error('Unexpected Web host imports');
const outputs = new Map([
  ['interfaces/panel/i18n/generated.ts', generateJavascript(panel, true)],
  ['interfaces/panel/i18n/fixtures.generated.ts', generateFixtureTests(catalog, fixtures)],
  ['interfaces/panel/web/i18n.generated.js', generateJavascript(web)],
  ['tools/i18n/catalog.generated.json', `${JSON.stringify(index, null, 2)}\n`],
  ['shared/i18n/src/generated.rs', generateRust(rust, fixtures)],
]);
if (host !== null) {
  const runtime = generateJavascript(selectKeys(key => key.startsWith('web.')));
  outputs.set('interfaces/panel/web/host.generated.js', runtime + host.slice(hostImport.length));
}
for (const [path, output] of outputs) {
  const file = join(root, path);
  if (check) {
    if (!existsSync(file) || readFileSync(file, 'utf8').replaceAll('\r\n', '\n') !== output) {
      console.error(`Stale catalog: ${file}`);
      process.exitCode = 1;
    }
  } else {
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, output);
  }
}
