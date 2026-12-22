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
const outputs = new Map([
  ['interfaces/panel/i18n/generated.ts', generateJavascript(catalog, true)],
  ['interfaces/panel/i18n/fixtures.generated.ts', generateFixtureTests(catalog, fixtures)],
  ['interfaces/panel/web/i18n.generated.js', generateJavascript(catalog)],
  ['tools/i18n/catalog.generated.json', `${JSON.stringify(index, null, 2)}\n`],
  ['shared/i18n/src/generated.rs', generateRust(catalog, fixtures)],
]);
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
