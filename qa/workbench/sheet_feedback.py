"""Evidence checks for the paired Web answer-to-sheet round trip."""
import json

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
    writes = [f for f in frames if f['method'] not in ('workbench.get', 'chat.history')]
    require([f['method'] for f in writes] == ['chat.send', 'workbench.create', 'workbench.apply', 'chat.send'],
            '发送或工作空间写入次数、顺序不符')
    first, create, update, second = [f['params'] for f in writes]
    require(create.get('factor') == 3 and create.get('presentation') == 'answer_sheet'
            and create.get('session') == session and create.get('source') == source
            and create.get('session_instance') == instance, '建表参数或来源不符')
    edit = update['edit']
    require(update.get('session_instance') == instance and edit.get('key') == key and edit.get('base_revision') == '1'
            and edit.get('ops') == [dict(op='set_cell', row_id=item['range']['rows'][0],
                                         column_id=item['range']['columns'][0], text='edited')], '保存目标或编辑操作不符')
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


def texts(node):
    if isinstance(node, str):
        yield node
    elif isinstance(node, (list, dict)):
        for child in node.values() if isinstance(node, dict) else node:
            yield from texts(child)


def verify_provider(calls, item):
    require(len(calls) == 1, '选区模型请求次数不符')
    found = []
    for text in texts(calls):
        if PREFIX in text:
            before, data = text.split(PREFIX, 1)
            selected, end = json.JSONDecoder().raw_decode(data.lstrip())
            found.append(selected)
            text = before + data.lstrip()[end:]
        require(PREFIX not in text and 'edited' not in text, '选区数据重复披露')
    require(found == [[dict(source=item, values=[['edited', '60'], ['B', '120']])]], '模型收到的选区或值不符')


def verify_history(rows, original, message):
    require(rows[:len(original)] == original, '原始回答或会话历史变化')
    tail = rows[len(original):]
    require(len(tail) == 2 and tail[0]['role'] == 'user' and tail[0]['content'] == message['text']
            and tail[0].get('workspace_feedback') == message['selection']
            and tail[1]['role'] == 'assistant' and tail[1]['content'] == REPLY
            and not any('answer' in row for row in tail), '选区历史或回复不符')
    metadata = {'role', 'content', 'timestamp', 'message_id', 'source_seq', 'run_id', 'author_user_id',
                'author_agent_id', 'context_tokens', 'context_window', 'total_tokens'}
    require(set(tail[0]) <= metadata | {'workspace_feedback'} and set(tail[1]) <= metadata
            and all('edited' not in text and PREFIX not in text for text in texts(tail)), '选区值进入后续历史')


def verify_label(parts, zh):
    expected = ('发送时引用的表格选区 · 1 个区域 · 4 个单元格' if zh else
                'Sheet selection at send time · Ranges: 1 · Cells: 4')
    require(''.join(''.join(parts).split()) == ''.join(expected.split()), '历史选区计数不符')
