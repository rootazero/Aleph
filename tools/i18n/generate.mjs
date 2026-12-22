import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { parseArgs } from 'node:util';
import { readCatalog } from './catalog.mjs';

const { values: { root, check } } = parseArgs({ options: {
  root: { type: 'string', default: process.cwd() },
  check: { type: 'boolean' },
} });
const { locales, keys, templates, rules } = readCatalog(root);
const index = {
  locales: locales.map(({ tag, published, pluralRule }) => ({
    tag, published, pluralRule,
    missing: Object.keys(keys).filter(key => !Object.hasOwn(templates[tag], key)),
  })),
  keys,
  rules: Object.keys(rules),
};
const output = `${JSON.stringify(index, null, 2)}\n`;
const file = join(root, 'tools/i18n/catalog.generated.json');
if (check) {
  if (!existsSync(file) || readFileSync(file, 'utf8').replaceAll('\r\n', '\n') !== output) {
    console.error(`Stale catalog: ${file}`);
    process.exitCode = 1;
  }
} else {
  writeFileSync(file, output);
}
