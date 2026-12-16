"""Independent byte oracle for wire.patch output (finite fixture numbers only)."""

import json
from pathlib import Path
import sys

from records import parse, require


def encode(value, ordered=True):
    return json.dumps(value, ensure_ascii=False, sort_keys=ordered, separators=(',', ':'))


def check_case(response, header, size, raw):
    expected = encode(dict(response, traceparent=header)).encode()
    require(expected == raw.encode(), 'bytes')
    require(len(expected) == size, 'length')


def mutations(response, header):
    body = dict(response, traceparent=header)
    without_id = {k:v for k,v in body.items() if k != 'id'}
    cases = dict(order=encode(dict(reversed(sorted(body.items()))), False),
                 missing=encode(without_id), wrong_null=encode(dict(body, id=None)),
                 id_type=encode(dict(body, id=str(body['id']))),
                 replay_id=encode(dict(body, id=92)),
                 nested_header=encode(dict(response, result=dict(traceparent=header))))
    if isinstance(body.get('result'), list) and body['result']:
        rows = body['result']
        cases.update(dropped=encode(dict(body, result=rows[:-1])),
                     batch=encode(dict(body, result=[dict(rows[0],revision=22), *rows[1:]])))
    if 'data' in body.get('error', {}):
        error = dict(body['error'])
        del error['data']
        cases.update(error_data=encode(dict(body, error=error)),
                     precedence=encode(dict(body, error=dict(error,code=-32602))),
                     stale_success=encode(dict(without_id, id=body['id'], error=None, result=True)))
    return cases


def verify(path):
    cases = []
    rejected = set()
    for line in Path(path).read_text().splitlines():
        if 'Z8CASE ' in line:
            cases.append(parse(line.split('Z8CASE ',1)[1]))
        elif 'Z8DIRECT ' in line:
            direct = parse(line.split('Z8DIRECT ',1)[1])
            require(len(direct)==2 and all('traceparent' not in parse(r) for r in direct), 'early')
        elif 'Z8BUDGET ' in line:
            budget, reserve = map(int, line.split('Z8BUDGET ',1)[1].split())
        elif 'Z8ECHO ' in line:
            echo = line.split('Z8ECHO ',1)[1]
    require(len(cases)==71, 'case coverage')
    for response, header, size, raw in cases:
        for name, bad in mutations(response, header).items():
            if bad == raw:
                continue
            try:
                check_case(response, header, len(bad.encode()), bad)
            except ValueError:
                rejected.add(name)
            else:
                raise ValueError(name)
        check_case(response, header, size, raw)
    require(len(rejected)==11, 'mutation coverage')
    require(reserve == len(encode(dict(traceparent=header)))-1, 'trace reserve')
    check_case(dict(id=0,jsonrpc='2.0',result=dict(text='中')),header,budget,
               encode(dict(id=0,jsonrpc='2.0',result=dict(text='中'),traceparent=header)))
    check_case(dict(id=91,jsonrpc='2.0',result=dict(a=1)),header,len(echo.encode()),echo)
    return dict(cases=len(cases), rejected=sorted(rejected), direct=direct, budget=budget, reserve=reserve)


if __name__ == '__main__':
    print(encode(verify(sys.argv[1])))
