// CLDR cardinal rules for plain non-negative integers. Return a disjunction
// of conjunctions. Empty disjunction = false, empty conjunction = true.
export function parsePluralRule(rule) {
  if (!rule) return [[]];
  const alternatives = [];
  for (const clause of rule.split(' or ')) {
    const terms = [];
    let possible = true;
    for (const term of clause.split(' and ')) {
      const match = /^([nivwftce])(?: % ([1-9]\d*))? (!?=) (\d+(?:\.\.\d+)?(?:,\d+(?:\.\.\d+)?)*)$/.exec(term);
      if (!match) throw new Error(`Unsupported CLDR relation: ${term}`);
      const [, operand, modulus, op, list] = match;
      const ranges = list.split(',').map(range => {
        const [min, max = min] = range.split('..').map(Number);
        return [min, max];
      });
      const negate = op === '!=';
      if (operand === 'n' || operand === 'i') {
        terms.push({ modulus: modulus ? Number(modulus) : null, negate, ranges });
      } else {
        // Fractional digits and compact/scientific exponents are always zero.
        if (ranges.some(([min]) => min === 0) === negate) possible = false;
      }
    }
    if (possible) alternatives.push(terms);
  }
  return alternatives;
}
