"""Evidence for publication and read-only fallback, without launching an application."""
import json
from uuid import uuid4


class PublicationCheck:
    def __init__(self, key, instance):
        self.key = key
        self.instance = instance
        self.writes = []
        self.markers = []

    def command(self, base):
        marker = 'private-fixture-' + uuid4().hex
        self.markers.append(marker)
        bundle = dict(entry='index.html', assets={'index.html': dict(media_type='text/html', content=marker)},
                      summary=f'Moving average {base + 1}', inputs=[], outputs=['save_version'], sources=[])
        return dict(action='publish_application', key=self.key, request_id=str(uuid4()),
                    base_revision=str(base), bundle=bundle)

    def public(self, value):
        text = str(value)
        assert not any(marker in text for marker in self.markers), 'Private application content exposed'

    def result(self, command, result, outcome):
        self.public(result)
        if outcome in ('denied', 'conflict'):
            expected = ('workbench access denied' if outcome == 'denied'
                        else f'revision conflict at Revision({len(self.writes)})')
            assert result.get('is_error') is True and expected in str(result['content']), outcome
            return
        assert outcome in ('write', 'replay') and not result.get('is_error')
        assert json.loads(result['content']) == dict(key=self.key, session_instance=self.instance,
                                                    request_id=command['request_id'],
                                                    revision=str(int(command['base_revision']) + 1))

    def database(self, db):
        rows = db.execute('SELECT instance,app_id,revision,request,version FROM application_versions '
                          'WHERE session=? ORDER BY revision', (self.key['session'],)).fetchall()
        assert len(rows) == len(self.writes)
        for revision, (row, write) in enumerate(zip(rows, self.writes), 1):
            assert row[:4] == (self.instance, self.key['id'], revision, write['request_id'])
            parent = str(revision - 1) if revision > 1 else None
            assert json.loads(row[4]) == dict(key=self.key, revision=str(revision), parent=parent,
                                              bundle=write['bundle'], config={})

    def directory(self, page):
        self.public(page)
        assert page['session_instance'] == self.instance
        assert isinstance(page.get('keys'), list)
        assert all(key['kind'] != 'application' for key in page['keys'])

    def summary(self, page, reason):
        items = [dict(key=self.key, summary=write['bundle']['summary'], revision=str(revision),
                      runnable=False, reason=reason) for revision, write in enumerate(self.writes, 1)]
        assert page == dict(session_instance=self.instance, items=items[::-1])

    def trace(self, events, call_id):
        self.public(events)
        calls = [event for event in events if event.get('call', {}).get('tool_name') == 'workspace_document']
        assert [event['kind'] for event in calls] == ['tool_call_started', 'tool_call_completed']
        assert call_id and all(event['call']['tool_id'] == call_id for event in calls)
        assert all(event['call']['input'] == {'action': 'publish_application'} for event in calls)

    def events(self, frames, run_id, modern, call_id):
        self.public(frames)
        # Check the response delta and its legacy alias separately, in delivery order.
        fields = {'stream.response_chunk': ('delta', 'content'), 'stream.reasoning': ('content',),
                  'stream.tool_update': ('progress',)}
        streams = {}
        for frame in frames:
            method = frame.get('method')
            for field in fields.get(method, ()):
                params = frame['params']
                if field in params:
                    stream = (params['run_id'], method, field, params.get('tool_id'))
                    streams.setdefault(stream, []).append(params[field])
        for chunks in streams.values():
            self.public(''.join(chunks))
        changes = [frame['params']['data'] for frame in frames
                   if frame.get('params', {}).get('topic') == 'workbench.changed']
        expected = dict(kind='application', session_key=self.key['session'], session_instance=self.instance)
        assert changes == [expected] * (len(self.writes) if modern else 0)
        self.trace([frame['params']['event'] for frame in frames
                    if frame.get('method') == 'stream.agent_trace' and frame['params']['run_id'] == run_id], call_id)
