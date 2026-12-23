import { compile } from './catalog.mjs';
import { parsePluralRule } from './plural.mjs';

function quote(text) {
  // Preserve escaped backslashes and protect line separators from indentation.
  return JSON.stringify(text).replace(/\\\\|\\[bf]|\\u[0-9a-f]{4}|[\u2028\u2029]/g, token => {
    if (token === '\\\\') return token;
    const code = JSON.parse(`"${token}"`).codePointAt(0);
    return `\\u{${code.toString(16)}}`;
  });
}
const variant = tag => tag.split('-').map(part => part[0].toUpperCase() + part.slice(1)).join('');
const indent = (text, depth = 1) => text.replace(/^./gm, c => '    '.repeat(depth) + c);

function localeType(locales) {
  const labels = new Map();
  for (const { tag } of locales) labels.set(tag.toLowerCase(), tag);
  for (const { tag, aliases } of locales) {
    for (const alias of aliases) labels.set(alias.toLowerCase(), tag);
  }
  const bases = new Map([...labels].filter(([label]) => !label.includes('-')));
  for (const { tag } of locales) {
    const base = tag.split('-')[0].toLowerCase();
    if (!bases.has(base)) bases.set(base, tag);
  }
  const arms = map => [...map].map(([label, tag]) => `${quote(label)} => Self::${variant(tag)},`).join('\n');
  return `#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Locale {
${indent(locales.map(({ tag }) => `${variant(tag)},`).join('\n'))}
}

impl Locale {
    pub fn resolve(tag: &str) -> Self {
        let tag = tag.to_ascii_lowercase().replace('_', "-");
        match tag.as_str() {
${indent(arms(labels), 3)}
            _ => match tag.split('-').next().unwrap_or_default() {
${indent(arms(bases), 4)}
                _ => Self::En,
            },
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
${indent(locales.map(({ tag }) => `Self::${variant(tag)} => ${quote(tag)},`).join('\n'), 3)}
        }
    }
}`;
}

function condition(rule, count) {
  return parsePluralRule(rule).map(terms => terms.map(({ modulus, negate, ranges }) => {
    const value = modulus ? `${count} % ${modulus}` : count;
    const patterns = ranges.map(([lo, hi]) => lo === hi ? lo : `${lo}..=${hi}`).join(' | ');
    return `${negate ? '!' : ''}matches!(${value}, ${patterns})`;
  }).join(' && ') || 'true').join(' || ') || 'false';
}

function render(parts) {
  const args = [];
  const format = parts.map(part => {
    if (typeof part === 'string') return part.replace(/[{}]/g, '$&$&');
    args.push(`arg_${part.arg}`);
    return '{}';
  }).join('');
  return args.length ? `format!(${quote(format)}, ${args.join(', ')})` : `${quote(parts.join(''))}.to_owned()`;
}

function message(template, rules) {
  if (Array.isArray(template)) return render(template);
  const { plural, branches } = template;
  let expr = render(branches.other);
  for (const [category, rule] of Object.entries(rules).reverse()) {
    if (category === 'other' || !branches[category]) continue;
    const test = condition(rule, `arg_${plural}`);
    expr = `if ${test} {\n${indent(render(branches[category]))}\n} else {\n${indent(expr)}\n}`;
  }
  return expr;
}

function translation(catalog, name, params, translations) {
  const args = ['locale: crate::Locale', ...Object.entries(params).map(([arg, type]) =>
    `arg_${arg}: ${type === 'integer' ? 'u64' : '&str'}`)];
  const english = catalog.locales.find(l => l.tag === 'en');
  const arms = catalog.locales.map(locale => {
    const { tag, pluralRule } = translations[locale.tag] ? locale : english;
    const expr = message(translations[tag], catalog.rules[pluralRule]);
    return `crate::Locale::${variant(locale.tag)} => ${expr},`;
  });
  return `pub fn ${name}(${args.join(', ')}) -> String {\n    match locale {\n${indent(arms.join('\n'), 2)}\n    }\n}`;
}

function modules(catalog, keys, prefix = '') {
  const groups = Map.groupBy(keys, key => key.slice(prefix.length).split('.')[0]);
  // Compatibility fields on the channel schema carry static English defaults.
  if (prefix === 'channels.panel.') {
    return keys.map(key => {
      if (Object.keys(catalog.keys[key]).length) throw new Error(`Expected a static channel field: ${key}`);
      const name = key.slice(prefix.length).toUpperCase();
      return `pub const ${name}: &str = ${quote(catalog.templates.en[key].join(''))};`;
    }).join('\n');
  }
  // Protocol labels borrow static strings and fall back to the caller's token.
  if (prefix === 'errors.terminate.' || prefix === 'notifications.telecom.') {
    const rows = keys.map(key => {
      if (Object.keys(catalog.keys[key]).length) throw new Error(`Expected a static label: ${key}`);
      const arms = catalog.locales.map(({ tag }) => {
        const parts = catalog.templates[tag][key] ?? catalog.templates.en[key];
        return `crate::Locale::${variant(tag)} => ${quote(parts.join(''))},`;
      });
      if (prefix === 'notifications.telecom.') {
        return `pub fn ${key.slice(prefix.length)}(locale: crate::Locale) -> &'static str {\n    match locale {\n${indent(arms.join('\n'), 2)}\n    }\n}`;
      }
      return `(${quote(key.slice(prefix.length))}, |locale| match locale {\n${indent(arms.join('\n'))}\n}),`;
    });
    if (prefix === 'notifications.telecom.') return rows.join('\n\n');
    return `type Label = fn(crate::Locale) -> &'static str;\npub const LABELS: &[(&str, Label)] = &[\n${indent(rows.join('\n'))}\n];`;
  }
  return [...groups].map(([name, group]) => {
    const key = prefix + name;
    if (!Object.hasOwn(catalog.keys, key)) return `pub mod ${name} {\n${indent(modules(catalog, group, `${key}.`))}\n}`;
    const translations = Object.fromEntries(catalog.locales.map(({ tag }) => [tag, catalog.templates[tag][key]]));
    return translation(catalog, name, catalog.keys[key], translations);
  }).join('\n\n');
}

function fixtureTests(catalog, fixtures) {
  const tests = fixtures.filter(f => f.templates || f.missing).map((f, index) => {
    const translations = {};
    let params = catalog.keys[f.key];
    for (const { tag, pluralRule } of catalog.locales) {
      if (f.missing && f.locale === tag) continue;
      if (f.templates) {
        if (!f.templates[tag]) continue;
        const compiled = compile(f.templates[tag], f.key, catalog.rules[pluralRule]);
        translations[tag] = compiled.template;
        params = compiled.params;
      } else {
        translations[tag] = catalog.templates[tag][f.key];
      }
    }
    const args = [`crate::Locale::resolve(${quote(f.locale)})`, ...Object.keys(params).map(arg => quote(f.args[arg]))];
    const fn = translation(catalog, 'translate', params, translations);
    // Numeric scalars are independent of the Rust string escaping under test.
    const scalars = Array.from(f.expected, c => c.codePointAt(0)).join(', ');
    return `#[test]\nfn ${f.key.replaceAll('.', '_')}_${index}() {\n${indent(fn)}\n    let actual = translate(${args.join(', ')});\n    assert_eq!(actual, ${quote(f.expected)});\n    assert_eq!(actual.chars().map(u32::from).collect::<Vec<_>>(), [${scalars}]);\n}`;
  });
  return `#[cfg(test)]\nmod fixtures {\n${indent(tests.join('\n\n'))}\n}`;
}

export function generateRust(catalog, fixtures) {
  return ['// Generated by tools/i18n/generate.mjs. Do not edit.', localeType(catalog.locales),
    modules(catalog, Object.keys(catalog.keys)), fixtureTests(catalog, fixtures)].join('\n\n') + '\n';
}
