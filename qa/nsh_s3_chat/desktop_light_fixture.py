"""Shared West Lake session for native desktop captures."""
import json
import os
import time

from run import s2


def appearance_record(scene, theme, translucency):
    # The scene's numeric font_scale is a geometry multiplier, not a Rust FontScale.
    preferences = dict(version=1, revision=1, themeRevision=1, scheme=theme,
                       size=dict(kind='scale', value=scene.get('text_size', 'default')))
    if translucency is not None:
        preferences['translucency'] = translucency
    return preferences


def chat_label(scene):
    return '打开聊天 ' + scene['title']


def save(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')


def seed_scene(profile, scene):
    # Windows session directories have underscores, but the metadata key retains colons.
    if scene.get('extra_sessions'):
        s2.seed_panel_filter_sessions(profile, scene['extra_sessions'])
    s2.seed_session_history(profile, index=False)
    key = 'agent:main:main:s120'
    folder = profile / 'data/sessions' / (key.replace(':', '_') if os.name == 'nt' else key)
    metadata = folder / 'metadata.json'
    meta = json.loads(metadata.read_text(encoding='utf-8'))
    now = int(time.time())
    meta.update(topic=scene['title'], last_active_at=now, message_count=len(scene['messages']))
    save(metadata, meta)
    with (folder / 'transcript.jsonl').open('w', encoding='utf-8') as transcript:
        for index, row in enumerate(scene['messages']):
            text = row['text']
            if 'map' in row:
                route = row['map']
                text += (f"\n\n**{route['title']}**　{route['summary']}\n\n" +
                         ' → '.join(route['stops']) + '\n\n' + row['after_map'])
            message = dict(id=f'west-lake-{index}', role=row['role'], content=text,
                           timestamp=now - len(scene['messages']) + index, metadata=None,
                           input_tokens=0, output_tokens=0, tool_call_id=None, tool_name=None)
            print(json.dumps(message, ensure_ascii=False), file=transcript)
