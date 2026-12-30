"""Evidence checks for the paired Web answer-to-sheet round trip."""
import json
import re

PREFIX = 'spreadsheet data selected for this turn (JSON):'
REPLY = 'Reviewed successfully'


class CheckFailed(ValueError):
    """A fixed QA diagnostic that can be persisted without external request data."""


def require(condition, message):
    if not condition:
        raise CheckFailed(message)


def safe_error(error):
    return str(error) if isinstance(error, CheckFailed) else type(error).__name__


def answer_source(answer):
    seq = answer['source_seq']
    require(type(seq) is int and seq > 0, '回答缺少来源序号')
    return dict(run_id=answer['answer']['run_id'], revision=answer['answer']['revision'], source_seq=str(seq),
                block_id='estimate', series_id='prices')


def verify_frames(frames, changes, message, source):
    item, = message['selection']['items']
    key, instance = item['key'], item['session_instance']
    session = key['session']
    base = dict(session=session, session_instance=instance, presentation='answer_sheet')
    writes = []
    for frame in frames:
        method, params = frame['method'], frame['params']
        if method == 'workbench.get':
            require(params == dict(key=key, presentation='editor'), '读取表格资源或范围不符')
        elif method == 'workbench.list':
            require(params in (base | dict(source=source), base | dict(key=key)), '查询关联表格范围不符')
        elif method != 'chat.history':
            writes.append(frame)
    require([f['method'] for f in writes] == ['chat.send', 'workbench.create', 'workbench.apply', 'chat.send'],
            '发送或工作空间写入次数、顺序不符')
    first, create, update, second = [f['params'] for f in writes]
    create_id, edit_id = create.get('request_id'), update.get('edit', {}).get('request_id')
    require(create_id != edit_id and all(isinstance(value, str) and re.fullmatch(
        r'[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}', value)
        for value in (create_id, edit_id)), '建表或修改请求标识不符')
    require(create == base | dict(source=source, factor=3, request_id=create_id)
            and type(create['factor']) is int, '建表参数或来源不符')
    op = dict(op='set_cell', row_id=item['range']['rows'][0], column_id=item['range']['columns'][0], text='edited')
    edit = dict(key=key, base_revision='1', request_id=edit_id, ops=[op])
    require(update == dict(session_instance=instance, edit=edit), '保存目标或编辑操作不符')
    expected = [dict(session_key=session, kind='sheet', id=key['id'], revision=r) for r in ('1', '2')]
    require(changes == expected, '工作空间变更资源、版本或次数不符')
    keys = [p.get('idempotency_key') for p in (first, second)]
    require(all(isinstance(k, str) and k.strip() for k in keys) and keys[0] != keys[1], '发送回执键缺失或复用')
    require(second.get('session_key') == session and second.get('message') == message
            and second.get('channel') == 'gui:chat' and second.get('stream') is True
            and type(second.get('expected_revision', 0)) is int
            and set(second) <= {'session_key', 'message', 'channel', 'stream', 'idempotency_key', 'expected_revision'},
            '选区发送目标、说明或结构不符')
    require(any(f['method'] == 'chat.history' and f['params'].get('session_key') == session
                for f in frames[frames.index(writes[-1]) + 1:]), '发送后未观察到 Panel 重读会话')


def check_extra_data(node):
    # Keep only fixture cells, so nested wrappers and object keys cannot split a row.
    cells = set()
    # Preserve duplicate keys in embedded JSON.
    decoder = json.JSONDecoder(object_pairs_hook=list)

    def visit(value, depth):
        require(depth <= 64, '额外数据嵌套过深')
        if isinstance(value, dict):
            for key, child in value.items():
                visit(key, depth + 1)
                visit(child, depth + 1)
        elif isinstance(value, (list, tuple)):
            for child in value:
                visit(child, depth + 1)
        elif isinstance(value, str):
            require(PREFIX not in value and 'edited' not in value, '选区数据重复披露')
            value = value.strip()
            if value in ('A', 'B', 'C', '60', '120', '90'):
                cells.add(value)
            end = 0
            for start in re.finditer(r'^"|[\[{]', value):
                if start.start() < end:
                    continue
                try:
                    data, end = decoder.raw_decode(value, start.start())
                except json.JSONDecodeError:
                    continue
                except RecursionError:
                    raise CheckFailed('额外数据嵌套过深') from None
                visit(data, depth + 1)
        elif value in (60, 120, 90):
            cells.add(str(int(value)))

    visit(node, 0)
    require(not any(pair <= cells for pair in ({'C', '90'}, {'B', '120'}, {'A', '60'})), '模型收到额外表格行')


def verify_provider(calls, item, follow):
    require(len(calls) == 1, '选区模型请求次数不符')
    body, = calls
    messages = body.get('messages', [])
    require(body.get('stream') is True and any(m.get('role') == 'user' and follow in str(m.get('content'))
                                               for m in messages), '选区请求缺少随访标记')
    check_extra_data({k: v for k, v in body.items() if k != 'messages'})

    def unique_fields(pairs):
        obj = dict(pairs)
        require(len(obj) == len(pairs), '选区 JSON 字段重复')
        return obj

    found = []
    for message in messages:
        if message.get('role') != 'user':
            check_extra_data(message)
            continue
        extras = [{k: v for k, v in message.items() if k != 'content'}]
        content = message['content']
        for part in content if isinstance(content, list) else [content]:
            if isinstance(part, dict) and part.get('type') == 'text':
                extras.append({k: v for k, v in part.items() if k != 'text'})
                part = part['text']
            if isinstance(part, str) and PREFIX in part:
                before, data = part.split(PREFIX, 1)
                found.append(json.loads(data, object_pairs_hook=unique_fields))
                part = before
            extras.append(part)
        check_extra_data(extras)
    require(found == [[dict(source=item, values=[['edited', '60'], ['B', '120']])]], '模型收到的选区或值不符')


def verify_history(rows, original, message):
    require(rows[:len(original)] == original, '原始回答或会话历史变化')
    tail = rows[len(original):]
    require(len(tail) == 2 and tail[0]['role'] == 'user' and tail[0]['content'] == message['text']
            and tail[0].get('workspace_feedback') == message['selection']
            and tail[1]['role'] == 'assistant' and tail[1]['content'] == REPLY
            and not any('answer' in row for row in tail), '选区历史或回复不符')
    strings = {'role', 'content', 'timestamp', 'message_id', 'run_id', 'author_user_id', 'author_agent_id'}
    bits = dict(source_seq=64, context_tokens=32, context_window=32, total_tokens=64)
    for row in tail:
        for key, value in row.items():
            if key == 'workspace_feedback' and row is tail[0]:
                continue
            if key in bits:
                require(type(value) is int and 0 <= value < 2 ** bits[key], '历史计数类型或范围不符')
            else:
                require(key in strings and isinstance(value, str), '历史消息字段或类型不符')
                check_extra_data(value)


def verify_label(parts, zh):
    expected = ('发送时引用的表格选区 · 1 个区域 · 4 个单元格' if zh else
                'Sheet selection at send time · Ranges: 1 · Cells: 4')
    require(''.join(''.join(parts).split()) == ''.join(expected.split()), '历史选区计数不符')
