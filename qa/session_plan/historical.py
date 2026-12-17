"""Isolated historical A/B/B/A diagnostic. Never used for retention."""
import json, os, sys, time, statistics
from pathlib import Path
from run import gateway, turn, sample_input, session, rpc, history_sends
from provenance import digest, live_executable


def replay(a, b, out):
    out.mkdir(parents=True)
    binaries = {k: v.resolve() / 'target/release/aleph-server' for k,v in zip('AB', (a,b))}
    hashes = {k:digest(v) for k,v in binaries.items()}
    if a.resolve() == b.resolve() or hashes['A'] == hashes['B']:
        raise ValueError('Historical builds must differ')
    grid = [(i,side,j,case) for i,side in enumerate('ABBA') for j in range(-2,10) for case in ('0','1000')]
    (out/'intent.json').write_text(json.dumps(dict(hashes=hashes, grid=grid, driver=digest(Path(__file__)))))
    pids = set()
    rows = []
    for i,side in enumerate('ABBA'):
        folder = out / f'{i}-{side}'
        folder.mkdir()
        server = binaries[side]
        with gateway(server, folder) as (url,root,script), (folder/'rows.jsonl').open('x') as f:
            pid = int((folder/'pid').read_text())
            if pid in pids or digest(Path(live_executable(pid,server))) != hashes[side]:
                raise ValueError('Unverified process')
            pids.add(pid)
            for group,label,j,case in grid:
                if group != i:
                    continue
                _,action,expected,sha = sample_input(case,'first')
                with history_sends() as sends:
                    key,receipts = turn(url,script,[action],f'check_{case}_{j}',None)
                    (receipt,elapsed,end), = receipts
                    if not receipt.get('success') or sends[key]:
                        raise ValueError('Failed receipt or pre-read')
                    spill = 0
                    if case == '1000':
                        path = Path(receipt['output'].split(': ',1)[1].split(' (',1)[0]).resolve()
                        if not path.is_relative_to(root.resolve()):
                            raise ValueError('Unexpected path')
                        spill = path.stat().st_size
                        if spill != {'A':89767, 'B':120634}[side]:
                            raise ValueError(f'Unexpected spill {spill}')
                    sizes = []
                    start = time.monotonic_ns()
                    with session(url) as ws:
                        hist = rpc(ws,'chat.history',{'session_key':key},2,sizes=sizes)
                    plan = hist.get('plan')
                    if sends[key] != 1 or (plan if case=='0' else not plan or plan['objective'] != action['value'] or
                            [dict(text=v['text'],status=v['status']) for v in plan['items']] != action['items']):
                        raise ValueError('Invalid historical restore')
                    restore = time.monotonic_ns()-start
                    if side=='B' and case=='1000' and (plan != expected or hist['plan_stamp']['revision']!='1'):
                        raise ValueError('Missing numbers or revision')
                    row = dict(group=i,side=side,index=j,case=case,pid=pid,session=key,load=os.getloadavg(),
                               sha=sha,spill=spill,write=elapsed,restore=restore,end=end,history=len(sizes[0].encode()))
                    print(json.dumps(row),file=f,flush=True)
                    rows.append(row)
    if [(r['group'],r['side'],r['index'],r['case']) for r in rows] != grid:
        raise ValueError('Incomplete grid')
    for case in ('0','1000'):
        if len({r['sha'] for r in rows if r['case']==case}) != 1:
            raise ValueError('Different inputs')
        for side in 'AB':
            selected = [r for r in rows if r['case']==case and r['side']==side and r['index']>=0]
            print(case,side,len(selected),{k: statistics.median(r[k] for r in selected) for k in ('write','restore','history','spill')})


if __name__ == '__main__':
    replay(*map(Path,sys.argv[1:]))
