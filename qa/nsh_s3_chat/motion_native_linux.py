#!/usr/bin/env python3
"""Observe a packaged GTK Aleph window through AT-SPI and X11 input."""
import asyncio
from collections import defaultdict
from contextlib import closing
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import sys
import time

import pyatspi
import websockets

from fixture_provider import MOTION_PROMPT
from run_linux import desktop_rpc, exercise_ime, observe, walk, xdotool

COORDS = pyatspi.WINDOW_COORDS
ROW = re.compile(r'Motion row (\d\d)')


def native_application(pid):
    desktop = pyatspi.Registry.getDesktop(0)
    return next((item for item in desktop if item and item.get_process_id() == pid), None)


def snapshot(pid):
    app = native_application(pid)
    if app is None:
        return [], []
    rows = []
    controls = []
    for item in walk(app):
        try:
            name = item.name or ''
            if name in ('Message', 'Stop', 'Jump to bottom'):
                bounds = item.queryComponent().getExtents(COORDS)
                controls.append((name, bounds.x, bounds.y, bounds.width, bounds.height))
            matches = list(ROW.finditer(name))
            if not matches:
                continue
            bounds = item.queryComponent().getExtents(COORDS)
            if len(matches) == 1:
                match = matches[0]
                rows.append((int(match[1]), bounds.x, bounds.y, bounds.height))
                continue
            text = item.queryText()
            for match in ROW.finditer(text.getText(0, -1)):
                x, y, _, height = text.getCharacterExtents(match.start(), COORDS)
                rows.append((int(match[1]), x, y, height))
        except (RuntimeError, NotImplementedError):
            continue
    return rows, controls


def visible_rows(rows, window, composer_y):
    left, top, width, height = window
    return sorted(set((number, y) for number, x, y, line_height in rows
                      if left <= x < left + width and top + 30 <= y < min(top + height, composer_y)
                      and 0 < line_height < 100))


def press_prompt():
    xdotool('type', '--clearmodifiers', MOTION_PROMPT)
    xdotool('key', 'Return')


def click_control(pid, window_id, name):
    item = observe(pid, lambda node: node.name == name, name, 8)
    bounds = item.queryComponent().getExtents(COORDS)
    assert bounds.width > 0 and bounds.height > 0, name
    xdotool('mousemove', '--window', window_id, str(bounds.x + bounds.width // 2),
            str(bounds.y + bounds.height // 2), 'click', '1')
    return bounds


def replay(pid, window_id, window, out):
    subprocess.run(['ibus', 'engine', 'xkb:us::eng'], check=True, timeout=6)
    composer = click_control(pid, window_id, 'Message')
    capture = None
    if executable := os.environ.get('ALEPH_QA_X11_TRACE'):
        left = max(0, composer.x - 40)
        capture = subprocess.Popen([executable, window_id, str(left), '120', '180',
                                    str(min(500, composer.y - 120)), str(out / 'x11-motion-strip.txt')])
    press_prompt()
    start = time.monotonic()
    trace = []
    try:
        while time.monotonic() - start < 12:
            rows, controls = snapshot(pid)
            composer = next((y for name, _, y, width, _ in controls if name == 'Message' and width > 0), None)
            shown = visible_rows(rows, window, composer) if composer is not None else []
            trace.append({'seconds': time.monotonic() - start, 'composer_y': composer,
                          'visible': shown, 'markers': sorted({row[0] for row in rows}),
                          'stop': any(name == 'Stop' for name, *_ in controls)})
            if any(number == 48 for number, _ in shown) and not trace[-1]['stop']:
                break
            time.sleep(0.025)
    finally:
        (out / 'gtk-motion-frames.json').write_text(json.dumps(trace), encoding='utf-8')
        if capture:
            assert capture.wait(timeout=4) == 0, 'X11 geometry capture failed'
    active = [frame for frame in trace if frame['visible'] and frame['stop']]
    latest = {max(number for number, _ in frame['visible']) for frame in active}
    assert len(latest) >= 2, f'Expected visible motion across live samples, got {sorted(latest)}'
    positions = defaultdict(set)
    for frame in active:
        for number, y in frame['visible']:
            positions[number].add(y)
    assert len({frame['composer_y'] for frame in active}) == 1, 'Composer moved while live output grew'
    assert any(number == 48 for number, _ in trace[-1]['visible']), 'Final paragraph did not follow into view'
    subprocess.run(['scrot', str(out / 'gtk-motion-tail.png')], check=True, timeout=5)

    composer = click_control(pid, window_id, 'Message')
    press_prompt()
    observe(pid, lambda item: item.name == 'Stop', 'live second turn', 5)
    xdotool('mousemove', '--window', window_id, str(composer.x + composer.width // 2),
            str(composer.y - 140), 'click', '--repeat', '7', '4')
    observe(pid, lambda item: item.name == 'Jump to bottom', 'jump after manual scroll', 6)
    before = set(visible_rows(snapshot(pid)[0], window, composer.y))
    assert before, 'No history paragraphs visible after scrolling'
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        rows, controls = snapshot(pid)
        if all(name != 'Stop' for name, *_ in controls):
            break
        time.sleep(0.03)
    assert time.monotonic() < deadline, 'Second reply did not finish'
    after = set(visible_rows(rows, window, composer.y))
    stationary = sorted(before & after)
    assert stationary, f'No stationary history paragraph: before={before}, after={after}'
    click_control(pid, window_id, 'Jump to bottom')
    deadline = time.monotonic() + 6
    while time.monotonic() < deadline:
        rows, controls = snapshot(pid)
        if all(name != 'Jump to bottom' for name, *_ in controls) and any(
                number == 48 for number, _ in visible_rows(rows, window, composer.y)):
            break
        time.sleep(0.03)
    assert time.monotonic() < deadline, 'Jump did not return to the final paragraph'
    return {'live_latest_rows': sorted(latest), 'live_geometry_samples': len(active),
            'max_positions_for_one_row': max(map(len, positions.values())),
            'stationary_paragraphs': stationary, 'jump': True}


async def verify_history(out, sqlite_version):
    assert sqlite3.sqlite_version == sqlite_version, sqlite3.sqlite_version
    database = out / 'aleph' / 'data' / 'sessions.db'
    with closing(sqlite3.connect(f'{database.as_uri()}?mode=ro', uri=True)) as connection:
        assert connection.execute('PRAGMA quick_check').fetchall() == [('ok',)]
        events = connection.execute("""
            SELECT payload_json FROM session_events
            WHERE event_type = 'user_message' AND retired_at IS NULL
            ORDER BY session_id, seq
        """).fetchall()
    messages = [json.loads(event)['content']['text'] for (event,) in events]
    assert messages == ['中国', MOTION_PROMPT, MOTION_PROMPT], messages

    async with websockets.connect('ws://127.0.0.1:18790/ws', proxy=None) as socket:
        async def rpc(identifier, method, params):
            await socket.send(json.dumps({'jsonrpc': '2.0', 'id': identifier, 'method': method, 'params': params}))
            async with asyncio.timeout(8):
                while True:
                    message = json.loads(await socket.recv())
                    if message.get('id') == identifier:
                        assert 'result' in message, message
                        return message['result']

        connection = await rpc(1, 'connect', {'client_info': {'name': 'qa-native-chat-motion'}})
        assert connection['authorized'] is True, connection
        listing = await rpc(2, 'sessions.list', {})
        for index, session in enumerate(listing['sessions'], start=3):
            history = await rpc(index, 'chat.history', {'session_key': session['key'], 'limit': 50})
            user_turns = [entry['content'] for entry in history['messages'] if entry['role'] == 'user']
            if user_turns != messages:
                continue
            motion_turns = [ROW.findall(entry['content']) for entry in history['messages']
                            if entry['role'] == 'assistant' and ROW.search(entry['content'])]
            expected = [f'{row:02d}' for row in range(1, 49)]
            assert motion_turns == [expected, expected], motion_turns
            data = json.dumps(history, ensure_ascii=False)
            (out / 'chat-history.json').write_text(data, encoding='utf-8')
            return {'sqlite_version': sqlite_version, 'user_messages': messages,
                    'rpc_motion_turns': len(motion_turns), 'rpc_markers_per_turn': len(expected)}
    raise AssertionError('The native session history did not contain all fixture paragraphs and 中国')


def main():
    # Keep the locked SQLite library in this process only.
    os.environ.pop('LD_PRELOAD', None)
    out = Path(sys.argv[1]).resolve()
    pid = int(sys.argv[2])
    window_id = str(int(sys.argv[3], 16))
    window = (0, 0, int(sys.argv[4]), int(sys.argv[5]))
    sqlite_version, endpoint, core_pid = sys.argv[6:9]
    with desktop_rpc(endpoint, expected_pid=int(core_pid)) as call:
        health = call(2, 'health', None)
    assert health['status'] == 'healthy' and health['timestamp'], health
    (out / 'desktop-ipc-health.json').write_text(json.dumps(health), encoding='utf-8')
    print(f'PASS Desktop IPC health from Core PID {core_pid}, UID {os.getuid()}', flush=True)
    observe(pid, lambda item: item.name == 'Connection: Connected', 'connected native GTK', 30)
    click_control(pid, window_id, 'Open Chat')
    click_control(pid, window_id, 'Message')
    app = native_application(pid)
    assert app is not None and all(item.getRoleName() != 'document web' for item in walk(app)), 'Expected a native GTK Panel'
    subprocess.run(['scrot', str(out / 'gtk-before.png')], check=True, timeout=5)
    exercise_ime(pid, out)
    result = replay(pid, window_id, window, out)
    result.update(asyncio.run(verify_history(out, sqlite_version)))
    (out / 'gtk-motion-result.json').write_text(json.dumps(result, ensure_ascii=False), encoding='utf-8')
    print(json.dumps(result, ensure_ascii=False), flush=True)


if __name__ == '__main__':
    main()
