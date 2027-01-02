"""Evidence checks for the paired Web answer-to-sheet round trip."""
import json
import re
from enum import Enum

PREFIX = 'spreadsheet data selected for this turn (JSON):'
REPLY = 'Reviewed successfully'
EDIT = 'qa-a1-271e49ca1f404723b3ab0b0c17fd46e9'


class CheckFailed(ValueError):
    """A fixed QA diagnostic that can be persisted without external request data."""


def require(condition, message):
    if not condition:
        raise CheckFailed(message)


class ReopenStage(Enum):
    BEFORE = '重开前检查'
    RELOAD = '重载页面'
    AFTER = '重载后检查'
    SAMPLE = '打开样本'
    HISTORY = '等待历史'
    REFERENCE = '核对选区'
    CAPTURE = '采集重开结果'


def safe_error(error):
    stage = getattr(error, '_sheet_reopen_stage', None)
    if isinstance(stage, ReopenStage):
        return f'{stage.value} {type(error).__name__}'
    return str(error) if isinstance(error, CheckFailed) else type(error).__name__


def block(complete):
    components = [dict(type='input', id='count', label='Quantity')]
    series = []
    if complete:
        components.extend(dict(type=kind, id=kind, reference='prices') for kind in ('table', 'chart'))
        series.append(dict(id='prices', multiplier='count', rows=[
            dict(label='A', value=20), dict(label='B', value=40), dict(label='C', value=30)]))
    return dict(catalog_version=2, id='estimate', fallback='QA price', complete=complete,
                layout=[dict(id=c['id']) for c in components], components=components,
                inputs=dict(count='2'), series=series)


def same_json(actual, expected):
    # Python equality treats true, 1 and 1.0 as interchangeable.
    return json.dumps(actual, sort_keys=True) == json.dumps(expected, sort_keys=True)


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
    op = dict(op='set_cell', row_id=item['range']['rows'][0], column_id=item['range']['columns'][0], text=EDIT)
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


def may_start_container_string(text, stop, decoded, last_close):
    # The closing quote of prose can double as the opening quote of a JSON key
    # or array element. A complete token must be followed by a JSON delimiter.
    prefix = decoded.rstrip()
    if not prefix or last_close.get(prefix[-1], -1) < stop:
        return False
    quote = text.find('"', stop)
    if quote == -1:
        return False
    if text[quote - 1] == '\\':
        # Leave escaped quotes to the JSON decoder.
        return True
    after = quote + 1
    while after < len(text) and text[after] in ' \t\r\n':
        after += 1
    if after == len(text):
        return False
    if prefix.endswith('{'):
        return text[after] == ':'
    return text[after] in ',]}'


def decode_candidate(decoder, text, start, remaining):
    # Decode at offset zero so JSONDecodeError never scans unrelated prose for
    # line numbers. Most speculative container starts fail within a few characters.
    size = 256 if text[start] == '"' else 32
    while True:
        window = text[start:start + size]
        try:
            data, length = decoder.raw_decode(window)
            return data, start + length, remaining
        except json.JSONDecodeError as error:
            remaining -= len(window)
            require(remaining >= 0, '额外数据解析次数过多')
            # Truncation can report the opening quote, or the start of an
            # incomplete escape, number or literal (the longest is -Infinity).
            truncated = (error.msg.startswith('Unterminated string')
                         or error.pos + len('-Infinity') >= len(window))
            if start + len(window) == len(text) or not truncated:
                return None, start, remaining
            size *= 2
        except RecursionError:
            raise CheckFailed('额外数据嵌套过深') from None


def check_extra_data(node):
    # Keep only fixture cells, so nested wrappers and object keys cannot split a row.
    cells = set()
    # A window can end mid-float. No fixture integer has more than three digits,
    # so skip conversion of longer integer tokens until the full number is visible.
    def fixture_integer(token):
        return int(token) if len(token) <= 3 else None

    # Reject duplicate keys before decoding can overwrite an earlier value.
    decoder = json.JSONDecoder(object_pairs_hook=unique_fields, parse_int=fixture_integer)
    blocks = (block(False), block(True))
    attempts = 0

    def visit(value, depth):
        nonlocal attempts
        require(depth <= 64, '额外数据嵌套过深')
        if isinstance(value, dict):
            require(value not in blocks, '重复的原始回答块')
            for key, child in value.items():
                visit(key, depth + 1)
                visit(child, depth + 1)
        elif isinstance(value, (list, tuple)):
            for child in value:
                visit(child, depth + 1)
        elif isinstance(value, str):
            require(PREFIX not in value and EDIT not in value, '选区数据重复披露')
            value = value.strip()
            if value in ('A', 'B', 'C', '60', '120', '90', '20', '40', '30'):
                cells.add(value)
            end = 0
            string_end = 0
            # Rule out incomplete raw containers without searching the suffix per quote.
            obj_end, array_end = value.rfind('}'), value.rfind(']')
            last_close = {'{': obj_end, '[': array_end, ',': array_end, ':': obj_end}
            remaining = 64 * len(value)
            for token in re.finditer(r'["\[{]', value):
                start = token.start()
                if start < end or (start < string_end and token.group() == '"'):
                    continue
                attempts += 1
                require(attempts <= 4096, '额外数据解析次数过多')
                data, stop, remaining = decode_candidate(decoder, value, start, remaining)
                if data is None:
                    continue
                # A closing quote in prose may also start a raw JSON key or value.
                # Keep container starts visible when the preceding delimiter allows it.
                if isinstance(data, str) and may_start_container_string(value, stop, data, last_close):
                    string_end = stop
                else:
                    end = stop
                visit(data, depth + 1)
        elif value in (60, 120, 90, 20, 40, 30):
            cells.add(str(int(value)))

    visit(node, 0)
    pairs = ({'C', '90'}, {'B', '120'}, {'A', '60'}, {'A', '20'}, {'B', '40'}, {'C', '30'})
    require(not any(pair <= cells for pair in pairs), '模型收到额外表格行')


def unique_fields(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), '请求 JSON 字段重复')
    return obj


def verify_route(body, current, model):
    messages = body.get('messages', [])
    require(body.get('stream') is True and body.get('model') == model and model
            and body.get('tools', []) == [] and type(body.get('max_tokens')) is int and body['max_tokens'] == 128
            and body.get('tool_choice') == dict(type='none') and len(messages) == 1
            and messages[0].get('role') == 'user', 'Auto 路由请求不符')
    text = messages[0].get('content')
    require(isinstance(text, str) and text.count('Context JSON: ') == 1, 'Auto 路由上下文缺失')
    context = json.loads(text.split('Context JSON: ', 1)[1], object_pairs_hook=unique_fields)
    require(context.get('current') == current, 'Auto 路由轮次不符')
    check_extra_data(body)


def verify_initial(calls, marker, ids):
    require(len(calls) == 5, '初始模型请求次数不符')
    model = calls[1].get('model')
    verify_route(calls[0], marker, model)
    for count, body in enumerate(calls[1:]):
        require(body.get('model') == model, '初始模型变化')
        verify_execution(body, ids, count, marker)


def verify_provider(calls, item, follow, ids):
    require(len(calls) == 2, '选区模型请求次数不符')
    route, body = calls
    verify_route(route, follow, body.get('model'))
    verify_execution(body, ids, 3, follow, item)


def verify_execution(body, ids, count, marker, item=None):
    messages = body.get('messages', [])
    require(len(ids) == len(set(ids)) == 3 and all(isinstance(i, str) and i for i in ids), '工具标识重复或缺失')
    require(body.get('stream') is True and body.get('tools') and any(
        m.get('role') == 'user' and marker in str(m.get('content')) for m in messages), '模型请求缺少轮次标记')
    extras = [{k: v for k, v in body.items() if k != 'messages'}]
    seen = 0
    found = []
    for message in messages:
        extras.append({k: v for k, v in message.items() if k != 'content'})
        content = message['content']
        for part in content if isinstance(content, list) else [content]:
            if isinstance(part, dict) and part.get('type') == 'tool_use':
                require(message.get('role') == 'assistant' and isinstance(content, list) and seen < count,
                        '工具历史位置或次数不符')
                expected = dict(type='tool_use', name='workspace_document', id=ids[seen],
                                input=dict(action='present_answer', block=block(seen == 2)))
                require(same_json(part, expected), '工具历史不符')
                seen += 1
                continue
            if message.get('role') != 'user':
                extras.append(part)
                continue
            if isinstance(part, dict) and part.get('type') == 'text':
                extras.append({k: v for k, v in part.items() if k != 'text'})
                part = part['text']
            if isinstance(part, str) and PREFIX in part:
                before, data = part.split(PREFIX, 1)
                found.append(json.loads(data, object_pairs_hook=unique_fields))
                part = before
            extras.append(part)
    require(seen == count, '工具历史缺失')
    check_extra_data(extras)
    expected = [] if item is None else [[dict(source=item, values=[[EDIT, '60'], ['B', '120']])]]
    require(same_json(found, expected), '模型收到的选区或值不符')


def watermark(rows):
    values = [row['tool_call'].get('observed_through') for row in rows if 'tool_call' in row]
    require(len(values) == 6 and all(type(v) is int and 0 < v < 2**64 and v == values[0] for v in values),
            '工具历史水位不一致或越界')
    require(all(type(row['source_seq']) is int and 0 <= row['source_seq'] <= values[0]
                for row in rows if 'source_seq' in row), '工具历史水位未覆盖来源')
    return values[0]


def verify_history(rows, original, message):
    current = watermark(rows)
    require(current >= watermark(original), '工具历史水位倒退')
    projected = [row | dict(tool_call=row['tool_call'] | dict(observed_through=current))
                 if 'tool_call' in row else row for row in original]
    require(same_json(rows[:len(original)], projected), '原始回答或会话历史变化')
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
