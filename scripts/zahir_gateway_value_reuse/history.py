from collections import Counter, defaultdict
from graphlib import TopologicalSorter, CycleError
from itertools import pairwise
from bisect import bisect_left


def constraints(items, edges, tick):
    lanes = defaultdict(dict)
    times = sorted(set(o["end"] for o in items))
    gates = [("end", t) for t in times]
    links = list(edges) + list(pairwise(gates))
    for o in items:
        i = o["id"]
        lane = lanes[o["socket"]]
        index = o["position"]
        if index in lane or o["end"] < o["start"]:
            links.append((i, i))
        lane[index] = i
        links.append((i, ("end", o["end"])))
        j = bisect_left(times, o["start"] - 2 * tick)
        if j:
            links.append((gates[j - 1], i))
    for lane in lanes.values():
        links.extend(pairwise(lane[k] for k in sorted(lane)))
    return links


def judge(ledger, budget=1_000_000):
    conflicts = list(ledger.get("contradictions", []))
    unknown = list(ledger.get("unknown", []))
    answers = []
    witness = []
    expanded = 0

    def result(verdict):
        return dict(
            verdict=verdict,
            conflicts=conflicts,
            unknown=unknown,
            alternatives=answers,
            witness=witness,
            expanded=expanded,
            assignments=[],
            strata={},
        )

    if conflicts:
        return result("violation")
    if unknown:
        return result("unknown")
    writes = ledger["operations"]
    reads = ledger["reads"]
    items = writes + reads
    ids = {o["id"] for o in items}
    if (
        len(ids) != len(items)
        or len(
            {o["epoch"] for o in items}
            | ({ledger["epoch"]} if "epoch" in ledger else set())
        )
        > 1
    ):
        conflicts.append("collision or revoked epoch")
        return result("violation")
    links = constraints(items, ledger["edges"], ledger["resolution"])
    live = "boot" in ledger

    def linear(extra):
        g = TopologicalSorter()
        for a, b in links + extra:
            g.add(b, a)
        try:
            return [i for i in g.static_order() if i in ids]
        except CycleError as e:
            if not conflicts:
                conflicts.append(e.args[1])
            return None

    if linear([]) is None:
        return result("violation")
    active = []
    for w in writes:
        if w.get("status", "applied") == "applied":
            active.append(w)
        elif w["status"] not in ("rollback", "noop", "exhausted") or not w.get(
            "verified"
        ):
            unknown.append(w["id"])
            return result("unknown")

    def visit(order, states):
        nonlocal expanded
        extra = list(pairwise(order))
        choices = []
        for r in reads:
            possible = (
                [r["ordinal"]]
                if live
                else [i for i, s in enumerate(states) if r["rows"] == s]
            )
            if not possible or min(possible) < 0 or max(possible) > len(order):
                if not conflicts:
                    conflicts.append(["no complete batch", r["id"]])
                return
            choices.append((r["id"], possible))
        stack = [([], extra)]
        while stack:
            assignment, edges = stack.pop()
            expanded += 1
            if expanded > budget:
                raise OverflowError
            if len(assignment) == len(choices):
                proof = linear(edges)
                if proof is not None:
                    answers.append(dict(commits=order, reads=sorted(assignment)))
                    if not witness:
                        witness.extend(proof)
                continue
            i, options = choices[len(assignment)]
            for n in options:
                bounds = []
                if n:
                    bounds.append((order[n - 1], i))
                if n < len(order):
                    bounds.append((i, order[n]))
                if len(options) == 1:
                    assignment.append((i, n))
                    edges.extend(bounds)
                    stack.append((assignment, edges))
                elif linear(edges + bounds) is not None:
                    stack.append((assignment + [(i, n)], edges + bounds))

    try:
        if live:
            visit([w["id"] for w in active], None)
        else:
            stack = [([], active, [ledger["anchor"]])]
            while stack:
                order, rest, states = stack.pop()
                expanded += 1
                if expanded > budget:
                    raise OverflowError
                if not rest:
                    visit(order, states)
                for j, w in enumerate(rest):
                    seq = order + [w["id"]]
                    if linear(list(pairwise(seq))) is None:
                        continue
                    state = states[-1].copy()
                    for k, v in w["delta"].items():
                        if v is None:
                            state.pop(k, None)
                        else:
                            state[k] = v
                    stack.append((seq, rest[:j] + rest[j + 1 :], states + [state]))
    except OverflowError:
        unknown.append("unexplored alternatives")
        return result("unknown")
    if not answers:
        return result("violation")
    if len(answers) > 1:
        unknown.append("ambiguous ownership")
        return result("unknown")
    conflicts.clear()
    out = result("unique")
    ordinals = {i: j for j, i in enumerate(answers[0]["commits"], 1)}
    found = dict(answers[0]["reads"])
    counts = Counter()
    for r in reads:
        i = r["id"]
        w = r["write"]
        n = found[i]
        k = None if w is None else n - ordinals[w]
        out["assignments"].append(
            dict(
                run=ledger.get("boot"),
                socket=r["socket"],
                id=i,
                write=w,
                ordinal=n,
                k=k,
                backlog=max(0, -k) if k is not None else None,
            )
        )
        counts[k] += 1
    out["strata"] = dict(counts)
    return out
