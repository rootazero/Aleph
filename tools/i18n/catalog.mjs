import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

const identifier = /^[A-Za-z_][A-Za-z_0-9]*$/;
const object = value => value !== null && typeof value === 'object' && !Array.isArray(value);
const sorted = map => Object.fromEntries([...map.keys()].sort().map(key => [key, map.get(key)]));

function readJson(file) {
  const text = readFileSync(file, 'utf8');
  const data = JSON.parse(text);
  // JSON.parse validates syntax but discards duplicate keys. Scan complete string tokens
  // so braces in values and equivalent Unicode escapes cannot hide duplicates.
  const stack = [];
  for (const [token, key, colon] of text.matchAll(/("(?:[^"\\]|\\.)*")(\s*:)?|[{}]/g)) {
    if (token === '{') stack.push(new Set());
    if (token === '}') stack.pop();
    if (colon) {
      const name = JSON.parse(key);
      if (stack.at(-1).has(name)) throw new Error(`${file}: duplicate key ${name}`);
      stack.at(-1).add(name);
    }
  }
  return data;
}

function canonical(tag) {
  try {
    if (typeof tag === 'string' && tag) return Intl.getCanonicalLocales(tag)[0];
  } catch (error) {
    throw new Error(`invalid tag or alias ${tag}`, { cause: error });
  }
  throw new Error('missing tag or alias');
}

function validateLocales({ base, locales }) {
  if (base !== 'en' || !Array.isArray(locales) || !locales.some(l => l.tag === base && l.published)) {
    throw new Error('missing published English base');
  }
  const names = new Set();
  for (const { tag, aliases, configValue, nativeName, published } of locales) {
    if (!Array.isArray(aliases) || typeof published !== 'boolean' || typeof nativeName !== 'string' || !nativeName.trim()) {
      throw new Error(`${tag}: missing locale metadata`);
    }
    const labels = [tag, ...aliases].map(canonical);
    for (const label of labels) {
      if (names.has(label)) throw new Error(`duplicate tag or alias ${label}`);
      names.add(label);
    }
    canonical(configValue);
    if (![tag, ...aliases].some(label => label.toLowerCase() === configValue.toLowerCase())) {
      throw new Error(`${tag}: unknown config alias ${configValue}`);
    }
  }
  return locales;
}

function compileText(text, key, params) {
  if (typeof text !== 'string' || !text.trim()) throw new Error(`${key}: empty or invalid translation`);
  const parts = [];
  let literal = '';
  for (const [token, name] of text.matchAll(/\{\{|\}\}|\{([A-Za-z_][A-Za-z_0-9]*)\}|[^{}]+|[{}]/g)) {
    if (name) {
      if (literal) parts.push(literal);
      literal = '';
      parts.push({ arg: name });
      if (!params.has(name)) params.set(name, 'string');
    } else if (token === '{' || token === '}') {
      throw new Error(`${key}: malformed placeholder`);
    } else {
      literal += token === '{{' || token === '}}' ? token[0] : token;
    }
  }
  if (literal) parts.push(literal);
  return parts;
}

export function compile(value, key, rules) {
  const params = new Map();
  if (!object(value)) {
    const template = compileText(value, key, params);
    return { template, params: sorted(params) };
  }
  const { $plural, ...branches } = value;
  if (typeof $plural !== 'string' || !identifier.test($plural) || !Object.hasOwn(branches, 'other')) {
    throw new Error(`${key}: invalid plural selector or missing other`);
  }
  params.set($plural, 'integer');
  for (const category of Object.keys(branches)) {
    if (!Object.hasOwn(rules, category)) throw new Error(`${key}: invalid plural category ${category}`);
    branches[category] = compileText(branches[category], key, params);
  }
  return { template: { plural: $plural, branches }, params: sorted(params) };
}

function readLocale(dir, rules, published) {
  const entries = new Map();
  function visit(group, prefix) {
    if (!object(group) || (published && !Object.keys(group).length)) throw new Error(`${prefix}: empty domain or group`);
    for (const [name, value] of Object.entries(group)) {
      const key = `${prefix}.${name}`;
      if (!identifier.test(name)) throw new Error(`${key}: path collision or invalid segment`);
      if (object(value) && !Object.hasOwn(value, '$plural')) visit(value, key);
      else entries.set(key, compile(value, key, rules));
    }
  }
  if (existsSync(dir)) {
    for (const file of readdirSync(dir).sort()) {
      if (!file.endsWith('.json')) continue;
      const domain = file.slice(0, -5);
      if (!identifier.test(domain)) throw new Error(`${file}: path collision or invalid domain`);
      visit(readJson(join(dir, file)), domain);
    }
  }
  return entries;
}

export function readCatalog(root) {
  const dir = join(root, 'locales');
  const locales = validateLocales(readJson(join(dir, 'manifest.json')));
  const data = readJson(join(root, 'tools/i18n/cldr/plurals.json')).supplemental['plurals-type-cardinal'];
  const rules = new Map();
  for (const { tag, pluralRule } of locales) {
    if (typeof pluralRule !== 'string' || !pluralRule.trim()) {
      throw new Error(`${tag}: pluralRule must be a non-empty string`);
    }
    const source = data[pluralRule];
    if (!source?.['pluralRule-count-other']) throw new Error(`missing plural rule ${pluralRule}`);
    rules.set(pluralRule, Object.fromEntries(Object.entries(source).map(([name, rule]) =>
      [name.slice('pluralRule-count-'.length), rule.split('@')[0].trim()])));
  }
  const catalogs = new Map();
  for (const { tag, pluralRule, published } of locales) {
    catalogs.set(tag, readLocale(join(dir, tag), rules.get(pluralRule), published));
  }
  const base = catalogs.get('en');
  if (!base.size) throw new Error('empty English catalog');
  const keys = new Map();
  for (const [key, { params }] of base) keys.set(key, params);
  const templates = new Map();
  for (const { tag, published } of locales) {
    const entries = catalogs.get(tag);
    const messages = new Map();
    for (const [key, { template, params }] of entries) {
      if (!keys.has(key)) throw new Error(`${tag}: extra key ${key}`);
      if (JSON.stringify(params) !== JSON.stringify(keys.get(key))) throw new Error(`${tag}: placeholder mismatch ${key}`);
      messages.set(key, template);
    }
    if (published) {
      for (const key of keys.keys()) if (!entries.has(key)) throw new Error(`${tag}: missing key ${key}`);
    }
    templates.set(tag, sorted(messages));
  }
  return { locales, keys: sorted(keys), templates: sorted(templates), rules: sorted(rules) };
}
