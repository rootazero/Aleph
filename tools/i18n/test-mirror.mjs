import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

export function mirror(context, source = 'locales') {
  const root = mkdtempSync(resolve('tools/i18n/test-'));
  context.after(() => rmSync(root, { recursive: true, force: true, maxRetries: 3 }));
  // Catalog mutation tests depend on a stable English/Chinese baseline.
  const manifest = JSON.parse(readFileSync(join(source, 'manifest.json'), 'utf8'));
  manifest.locales = ['en', 'zh-Hans'].map(tag => manifest.locales.find(locale => locale.tag === tag));
  for (const {tag} of manifest.locales) {
    cpSync(join(source, tag), join(root, 'locales', tag), { recursive: true });
  }
  writeFileSync(join(root, 'locales/manifest.json'), JSON.stringify(manifest));
  cpSync('tools/i18n/cldr', join(root, 'tools/i18n/cldr'), { recursive: true });
  return root;
}
