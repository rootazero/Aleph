"""Replay the two historical diagnostic fixtures and the joint stock process."""
import base64
from collections import Counter
import re

from records import parse, require
from wire import encode


MODES = ('noop', 'route', 'single', 'all')
IDS = [f'aleph/search/providers/test-{i:04}' for i in range(1000)]
DIGEST = 'a69a73122b39de1922c4cb8973b1832677f0c8567df009282e4d64871a2bbf17'


def check_trace(trace, changes, factor):
    # The diagnostic patch inserts a counter only at its first increment.
    values = dict(calls=changes*factor, built=changes*factor,
                  commits=int(bool(changes)), notify=int(bool(changes)))
    for k, value in values.items():
        require(trace.get(k, 0) == value, k)
    return values


def rows(root, name, prefix):
    require((root/(name+'.rc')).read_text().strip() == '0', name)
    with (root/(name+'.log')).open() as stream:
        for line in stream:
            if line.startswith(prefix+' '):
                yield parse(line[len(prefix)+1:])


def direct(root, mount, mode):
    name = f'direct-{mount}-{mode}'
    changed = dict(single=1,all=1000).get(mode,0)
    previous = [1 if mount == 'default' else 5]*1000
    pids = set()
    for i, d in enumerate(rows(root,name,'R7')):
        pids.add(d['pid'])
        require((d['mode'],d['mount'],d['i'],d['warm'],d['diag'],d['n']) ==
                (mode,mount=='extra',i,i<5,True,1000), name)
        require(d['changed']==changed and d['events']==bool(changed) and
                d['leaked']==d['stale_accepted']==0, 'replacement')
        write, = d['writes']
        require(write['ok'], 'write')
        counts = check_trace(write['trace'],changed,1)
        before, after = d['before']['v'], d['after']['v']
        require(before == previous and len(after)==1000,'state')
        delta = [j for j,(a,b) in enumerate(zip(before,after)) if a!=b]
        require(len(delta)==changed and all(after[j]==max(before)+1 for j in delta), 'advance')
        if mode=='single':
            require(delta==[[0,500,999][i%3]], 'single index')
        require(sorted(r['reader'] for r in d['reads']) == [0,1,2], 'readers')
        for r in [d['before'],*d['reads'],d['after']]:
            require((r['seq'],r['pid'],r['rows'],r['cursor'])==(i,d['pid'],1000,0), 'cut')
            require(r['ids']==IDS and r['digest']==DIGEST and r['v'] in (before,after)
                    and not r['error'] and not r['timeout'], 'batch')
        previous = after
    require(len(pids)==1 and i==34, name)
    return dict(pid=pids.pop(), rounds=i+1, **counts)


def mechanism(root):
    result = {m:{k:direct(root,m,k) for k in MODES} for m in ('default','extra')}
    for n in (1,100,1000):
        series = {}
        counts = Counter()
        for d in rows(root,f'mech-persisted-{n}','PATCH'):
            k = d['mode']
            changed = dict(single=1,all=n).get(k,0)
            require(d['ok'] and (d['n'],d['changes'],d['i'])==(n,changed,counts[k]), k)
            series[k] = check_trace(d['trace'],changed,2)
            counts[k]+=1
        require(counts==dict.fromkeys(MODES,35),'persisted')
        result[str(n)] = series
    for name, tag, key, expected in [('mech-mixed','LEASE','foreign',True),
                                     ('mech-life','LIFE','valid',[False,False,True])]:
        data = [r for r in rows(root,name,tag) if r.get('kind','failed')=='failed']
        require([r['i'] for r in data]==list(range(35)) and all(r[key]==expected for r in data),tag)
        result[tag] = dict(rounds=len(data),observed=expected)
    return result


def check_team(first, hit, conflict):
    require(list(first)==['id','jsonrpc','result','traceparent'] and first['result']['team_id'], 'first')
    require(hit==dict(jsonrpc='2.0',result=first['result'],id=3) and
            list(hit)==['jsonrpc','result','id'], 'hit')
    require(conflict==dict(jsonrpc='2.0',error=dict(code=-32602,
            message='idempotency_key already belongs to a different request'),id=4)
            and list(conflict)==['jsonrpc','error','id'], 'conflict')


def joint(root):
    folder = root/'qa/combined9'
    report = parse((folder/'report.json').read_bytes())
    require(report['exit']==0 and report['bootstrap_replay_status']==report['expired_ticket_status']==401
            and report['literal_loopback']['explicit_invalid_device_denied'] and
            all(report[k] is True for k in ['cookie_survived_rebind','rotation_revoked_cookie_and_shared_token',
                'device_role_demotion_and_deactivation','ticket_revocation_persisted_across_rebind']), 'auth')
    with (folder/'authorization.log').open() as log:
        require(f" pid={report['pid']} " in log.readline(), 'process')
    team, inputs, lengths = [], [], {}
    for name in ['team2','team3','team4','small','voice-1','voice0','voice1']:
        request = parse((folder/(name+'.req')).read_bytes())
        raw = (folder/(name+'.res')).read_bytes()
        msg = parse(raw)
        require(msg['id']==request['id'] and msg['jsonrpc']=='2.0', name)
        traced = name not in ('team3','team4')
        if traced:
            require(re.fullmatch('00-[0-9a-f]{32}-[0-9a-f]{16}-01',msg['traceparent']), 'trace')
        require(encode(msg,traced).encode()==raw, 'wire order')
        lengths[name] = len(raw)
        if name.startswith('team'):
            require(request['method']=='teams.create_from_roster' and request['id']==int(name[-1]), name)
            team.append(msg)
            inputs.append(request['params'])
        elif name=='voice1':
            require(msg['error']==dict(code=-32602,data=dict(kind='too_large'),message='Voice turn failed'), name)
        else:
            require(request['method']=='voice.turn.synthesize',name)
            size = 300 if name=='small' else 786312
            audio = base64.b64encode(b'ID3'+b'0'*(size-3)).decode()
            require(msg['result']==dict(mime_type='audio/mpeg',audio_base64=audio),name)
    require(inputs[0]==inputs[1] and inputs[0]!=inputs[2]==dict(inputs[0],team_name='other'), 'requests')
    check_team(*team)
    require([lengths[k] for k in ('small','voice-1','voice0','voice1')]==[552,1048575,1048576,189], 'budget')
    return dict(lengths=lengths,authorization=report)
