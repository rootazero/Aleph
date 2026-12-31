"""Own an isolated production Gateway and deterministic model endpoint for QA."""
import asyncio
import base64
from contextlib import contextmanager
import hashlib
from html.parser import HTMLParser
import json
import os
from pathlib import Path
import re
import secrets
import signal
import socket
import subprocess
import sys
import tempfile
import time
import uuid
from urllib.parse import urljoin
from urllib.request import Request, urlopen


SHELL_ORIGINS = ('desktop_ipc', 'gateway_panel')
SHELL_TIERS = ('plan', 'ask', 'auto', 'full')


def shell_policy_config(deny):
    """Use the same policy on both isolated Cores, including the opposite ingress."""
    rules = {'global': 'policies.tool_permissions', 'agent': 'agents.list.tool_permissions',
             **{origin: f'policies.panel_ingress.{origin}' for origin in SHELL_ORIGINS}}
    return '\n[sandbox]\nenabled = true\n' + ''.join(
        f'\n[{section}.overrides]\nbash = "{"deny" if name == deny else "allow"}"\n'
        for name, section in rules.items())


def check_shell_policy(rows, listeners, *, gateway_only=False):
    origins = ('gateway_panel',) if gateway_only else SHELL_ORIGINS
    expected = {(origin, layer, tier) for origin in origins
                for layer in (None, 'global', 'agent', 'ingress')
                for tier in (('full',) if layer else SHELL_TIERS)}
    if (bool(listeners) == gateway_only or any(n != 0 for n in listeners) or len(rows) != len(expected)
            or {(row['origin'], row['denied_by'], row['tier']) for row in rows} != expected):
        raise RuntimeError('shell_policy_incomplete_or_listening')
    denied_effects = 0
    for row in rows:
        allowed = not row['denied_by'] and row['tier'] in ('auto', 'full')
        if not allowed:
            denied_effects += row['effects']
        if (row['effects'] != int(allowed)
                or row['prompts'] != int(not row['denied_by'] and row['tier'] == 'ask')):
            raise RuntimeError('shell_policy_unexpected_prompt_or_effect')
    result = {'denied_effects': denied_effects, 'prompts': sum(row['prompts'] for row in rows),
              'effects': sum(row['effects'] for row in rows)}
    if not gateway_only:
        result['desktop_network_listeners'] = max(listeners)
    return result


async def set_live_ingress(call, origin, action):
    other = next(name for name in SHELL_ORIGINS if name != origin)
    saved = await call('config.update_tool_permissions', {
        'idempotency_key': str(uuid.uuid4()),
        'panel_ingress': {origin: {'overrides': {'bash': action}}},
    })
    current = await call('config.get_tool_permissions', {})
    for snapshot in (saved, current):
        for name, expected in ((origin, action), (other, 'deny')):
            entry = snapshot['panel_ingress'][name]
            if any(entry[kind]['overrides']['bash'] != expected for kind in ('configured', 'effective')):
                raise RuntimeError('shell_policy_live_readback')


async def check_live_ingress(call, model, root, origin, *, journal=None):
    """Flip the initially allowed entry in an isolated fixture without restarting Core."""
    from sandbox.policy_evidence import PolicyScope
    scope = journal or PolicyScope(None)
    turns = []
    for action in ('deny', 'allow'):
        with scope.phase('live_change'):
            await set_live_ingress(call, origin, action)
        allowed = action == 'allow'
        options = {'journal': journal, 'scenario': 'live'} if journal else {}
        row = await shell_policy_turn(call, model, root, origin, 'full', None if allowed else 'live', **options)
        if row['prompts'] or row['effects'] != int(allowed) or row['tool_sent'] != allowed:
            raise RuntimeError('shell_policy_live_effect')
        turns.append(row)
    return turns


async def shell_policy_turn(call, model, root, origin, tier, denied_by, *, approve_fixture=False,
                            journal=None, scenario=None):
    """Count file effects independently. Only approve exact, single-use fixture commands."""
    from sandbox.policy_evidence import PolicyScope
    scope = journal or PolicyScope(None)
    if scenario is None:
        scenario = ('restored' if denied_by == 'restored' else 'approval') if approve_fixture else 'policy'
    with scope.attempt(scenario, tier=tier, denied_by=denied_by) as attempt:
        return await _policy_turn(call, model, root, origin, tier, denied_by, approve_fixture, attempt)


async def _policy_turn(call, model, root, origin, tier, denied_by, approve_fixture, attempt):
    if os.name == 'nt':
        # AppContainer can expose a different PowerShell drive from the process cwd.
        marker = secrets.token_urlsafe(9) + '.txt'
        expected = root / 'home/.aleph/workspaces/main' / marker
        location = str(expected.absolute()).replace("'", "''")
        cmd = f"Add-Content -Value observed -LiteralPath '{location}'"
        # Match MAX_SUMMARY_CHARS in exec_approval/action.rs before arming the model.
        if tier == 'ask' and len(cmd) > 200:
            raise RuntimeError('shell_policy_command_too_long')
    else:
        marker = f'shell-qa-{uuid.uuid4().hex}.txt'
        expected = root / marker
        cmd = f'echo observed >> {marker}'
    message, future = model.arm({'cmd': cmd})
    if denied_by == 'ingress':
        # A slash request can fall through to the guarded model turn.
        import shlex
        model.message = message = f"/bash --cmd {shlex.quote(cmd)}"
    prompts = 0
    deadline = asyncio.get_running_loop().time() + 40
    with attempt.phase('request'):
        async with asyncio.timeout_at(deadline):
            sent = await call('chat.send', {'message': message, 'channel': 'gui:chat',
                                            'mode': 'code', 'exec_tier': tier})
            session, run = sent['session_key'], sent['run_id']
            if not session or not run:
                raise RuntimeError(f'{origin}_chat_send_receipt')
    with attempt.phase('tool') as tool:
        if not future.done():
            try:
                prompts = await _policy_approvals(call, future, deadline, session, origin, tier, denied_by,
                                                  approve_fixture, cmd, attempt)
            except BaseException:
                # The tool may have replied while the approval RPC was in flight.
                if future.done() and not future.cancelled() and future.exception() is None:
                    attempt.received(future.result(), model.sent, tool)
                raise
        async with asyncio.timeout_at(deadline):
            block = await future
        attempt.received(block, model.sent, tool)
    with attempt.phase('history') as summary:
        summary['count'] = 0
        async with asyncio.timeout_at(deadline):
            while True:
                history = await call('chat.history', {'session_key': session, 'limit': 16})
                summary['count'] += 1
                if not history['active_run'] and any(row.get('run_id') == run and row['role'] == 'assistant'
                                                     for row in history['messages']):
                    break
                await asyncio.sleep(.25)
    allowed = not denied_by and (approve_fixture or tier in ('auto', 'full'))
    with attempt.phase('file_check') as checks:
        paths = list(root.rglob(marker))
        effect_error = 'shell_policy_approval_effect' if approve_fixture else 'shell_policy_unexpected_prompt_or_effect'
        if paths and (not allowed or paths != [expected] or expected.resolve() != expected.absolute()):
            raise RuntimeError(effect_error)
        lines = expected.read_text(encoding='utf-8-sig').splitlines() if paths else []
        effects = len(lines)
        checks.update(effects=effects, prompts=prompts, tool_sent=model.sent)
        if paths and lines != ['observed']:
            raise RuntimeError(effect_error)
    with attempt.phase('verify'):
        _verify_policy_result(block, model.sent, allowed, approve_fixture, prompts, denied_by, tier, effects)
    return {'origin': origin, 'tier': tier, 'denied_by': denied_by, 'prompts': prompts,
            'effects': effects, 'tool_sent': model.sent, 'run_id': run,
            'slash_requested': message.startswith('/bash ')}


async def _policy_approvals(call, future, deadline, session, origin, tier, denied_by, approve_fixture, cmd, attempt):
    prompts = 0
    with attempt.phase('approval_query') as query:
        query['count'] = 0
        while not future.done() and asyncio.get_running_loop().time() < deadline:
            async with asyncio.timeout_at(deadline):
                pending = (await call('exec.approvals.pending', {}))['pending']
            query['count'] += 1
            for item in pending:
                record = item['record']
                if record.get('session_key') != session:
                    raise RuntimeError('unexpected_approval_session')
                prompts += 1
                query['prompts'] = prompts
                decision = 'deny'
                if approve_fixture:
                    if (tier != 'ask' or prompts != 1 or record.get('command') != f'bash: {cmd}'
                            or set(record.get('allowed_decisions', [])) != {'allow-once', 'deny'}):
                        raise RuntimeError('shell_policy_unexpected_approval')
                    if denied_by == 'restored':
                        for action in ('deny', 'allow'):
                            with attempt.phase('live_change'):
                                async with asyncio.timeout_at(deadline):
                                    await set_live_ingress(call, origin, action)
                    decision = 'allow-once'
                with attempt.phase('approval_reply'):
                    async with asyncio.timeout_at(deadline):
                        reply = await call('exec.approval.resolve', {'id': record['id'], 'decision': decision})
                        if reply.get('ok') is not True:
                            raise RuntimeError('approval_resolution_failed')
            if not future.done():
                remaining = deadline - asyncio.get_running_loop().time()
                if remaining <= 0:
                    break
                await asyncio.wait({future}, timeout=min(remaining, .75))
    return prompts


def _verify_policy_result(block, sent, allowed, approve_fixture, prompts, denied_by, tier, effects):
    if denied_by == 'live' and sent:
        raise RuntimeError('shell_policy_live_effect')
    if approve_fixture and (prompts != 1 or not sent or block is None):
        raise RuntimeError('shell_policy_missing_approval_receipt')
    if allowed:
        if not sent or not isinstance(block, dict) or block.get('is_error', False) is not False:
            raise RuntimeError('shell_policy_launch_failed')
        value = json.loads(block['content'])
        if not isinstance(value, dict) or value.get('success') is not True:
            raise RuntimeError('shell_policy_launch_failed')
    elif block is not None:
        if not isinstance(block, dict) or not isinstance(block.get('content'), str):
            raise RuntimeError('shell_policy_missing_refusal')
        reason = block['content'].lower()
        if denied_by == 'restored' and 'shell authority is unavailable or changed (policy)' not in reason:
            raise RuntimeError('shell_policy_stale_approval_reason')
        if (not sent or block.get('is_error') is not True or not any(word in reason for word in
                ('denied', 'policy', 'plan mode', 'planning', 'rejected', 'not allowed', 'refused'))):
            raise RuntimeError('shell_policy_missing_refusal')
    elif sent:
        raise RuntimeError('shell_policy_missing_refusal')
    if approve_fixture and effects != int(denied_by is None):
        raise RuntimeError('shell_policy_approval_effect')
    if effects != int(allowed) or prompts != int(not denied_by and tier == 'ask' or approve_fixture):
        raise RuntimeError('shell_policy_unexpected_prompt_or_effect')


def free_port():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


def panel_asset_names(index):
    descriptor = re.search(rb'<script type="application/json" id="nsh-app">([^<]+)</script>', index)
    if descriptor is None:
        raise ValueError("panel_asset_missing_nsh_descriptor")
    app = json.loads(descriptor[1])
    wasm, code = app["wasm"], app["code"]
    if (app.get("id") != "com.aleph.panel"
            or not re.fullmatch(r"nsh\.[a-f0-9]+\.wasm", wasm)
            or not re.fullmatch(r"app\.[a-f0-9]+\.js", code)):
        raise ValueError("panel_asset_invalid_descriptor")
    return "index.html", wasm, code


def panel_entry_digest(raw, csp_headers):
    """Hash the served entry with its one CSP-bound boot nonce normalised."""
    # Old receipts stored a single header string.
    if isinstance(csp_headers, str):
        csp_headers = [csp_headers]
    if not isinstance(csp_headers, list) or not all(isinstance(header, str) for header in csp_headers):
        raise ValueError("panel_asset_entry_csp_invalid")

    class NonceTags(HTMLParser):
        def __init__(self):
            super().__init__()
            self.nonces = []

        def handle_starttag(self, tag, attrs):
            for name, value in attrs:
                if name == "nonce":
                    self.nonces.append((tag, "data-aleph-nsh-boot" in dict(attrs), value, self.get_starttag_text()))

    parser = NonceTags()
    parser.feed(raw.decode("utf-8"))
    parser.close()
    if not parser.nonces:
        return hashlib.sha256(raw).hexdigest(), None
    if len(parser.nonces) != 1:
        raise ValueError("panel_asset_entry_nonce_invalid")
    tag, boot, nonce, source = parser.nonces[0]
    if (tag != "script" or not boot or not nonce or not re.fullmatch(r"[A-Za-z0-9+/]{32}", nonce)
            or len(base64.b64decode(nonce, validate=True)) != 24):
        raise ValueError("panel_asset_entry_nonce_invalid")
    token = f"'nonce-{nonce}'"
    nonce_bound = False
    for policy in ",".join(csp_headers).split(","):
        directives = {}
        for directive in policy.split(";"):
            fields = re.findall(r"[^ \t\r\n\f]+", directive)
            if fields:
                # CSP uses the first occurrence of a directive in each policy.
                directives.setdefault(fields[0].lower(), fields[1:])
        script_sources = directives.get("script-src", directives.get("default-src"))
        if script_sources is None:
            continue
        if token not in script_sources:
            raise ValueError("panel_asset_entry_nonce_csp_mismatch")
        nonce_bound = True
    if not nonce_bound:
        raise ValueError("panel_asset_entry_nonce_csp_mismatch")
    attributes = re.finditer(r'''\s+([^\s=/>]+)(?:\s*=\s*("[^"]*"|'[^']*'|[^\s>]+))?''', source)
    match = next((item for item in attributes if item[1].lower() == "nonce"), None)
    if not match or match[2] != f'"{nonce}"' or raw.count(source.encode()) != 1:
        raise ValueError("panel_asset_entry_nonce_invalid")
    start, end = match.span(2)
    canonical_tag = source[:start + 1] + "ALEPH_QA_NONCE" + source[end - 1:]
    canonical = raw.replace(source.encode(), canonical_tag.encode(), 1)
    return hashlib.sha256(canonical).hexdigest(), nonce


def capture_panel_assets(url, output=None, *, open_url=urlopen):
    """Capture the canonical NSH entry, engine, and app code as served."""
    base = urljoin(url, "/v1/panel/")
    if output is not None:
        output.mkdir(parents=True, exist_ok=True)

    def response_for(name):
        return open_url(Request(base + name, headers={"Accept-Encoding": "identity"}), timeout=30)

    def require_identity(response):
        if response.headers.get("Content-Encoding", "identity") != "identity":
            raise ValueError("panel_asset_identity_encoding_required")

    with response_for("index.html") as response:
        require_identity(response)
        index = response.read(1048577)
        if len(index) > 1048576:
            raise ValueError("panel_asset_index_too_large")
        csp_headers = response.headers.get_all("Content-Security-Policy", [])
    entry, *resources = panel_asset_names(index)
    sha256, nonce = panel_entry_digest(index, csp_headers)
    assets = {entry: {"sha256": sha256, "bytes": len(index), "raw_sha256": hashlib.sha256(index).hexdigest(),
                     "nonce": nonce, "csp": csp_headers}}
    if output is not None:
        (output / entry).write_bytes(index)
        assets[entry]["capture"] = str(output / entry)
    for name in resources:
        digest = hashlib.sha256()
        size = 0
        destination = (output / name).open("wb") if output is not None else None
        try:
            with response_for(name) as response:
                require_identity(response)
                while chunk := response.read(1048576):
                    digest.update(chunk)
                    size += len(chunk)
                    if destination is not None:
                        destination.write(chunk)
        finally:
            if destination is not None:
                destination.close()
        assets[name] = {"sha256": digest.hexdigest(), "bytes": size}
        if output is not None:
            assets[name]["capture"] = str(output / name)
    return assets


def panel_assets_unchanged(url, before):
    def comparable(assets):
        return {name: {key: value for key, value in item.items() if key not in {"capture", "raw_sha256", "nonce", "csp"}}
                for name, item in assets.items()}

    return comparable(capture_panel_assets(url)) == comparable(before)


def panel_fixture_config(port, provider_port, *, mid_turn_steering=True, ping_interval_secs=None, panel_web_dir=None):
    ping_interval = "" if ping_interval_secs is None else f"ping_interval_secs = {ping_interval_secs}\n"
    panel_dir = ""
    if panel_web_dir is not None:
        # JSON escapes C0 controls, but TOML basic strings also require escaping DEL.
        quoted_dir = json.dumps(str(panel_web_dir), ensure_ascii=False).replace("\x7f", r"\u007F")
        panel_dir = f"panel_web_dir = {quoted_dir}\n"
    return f'''[execution]
mid_turn_steering = {str(mid_turn_steering).lower()}
[general]
default_provider = "phase9-qa"
[providers.phase9-qa]
enabled = true
verified = true
protocol = "anthropic"
base_url = "http://127.0.0.1:{provider_port}"
api_key = "qa-not-a-real-key"
models = ["phase9-qa"]
timeout_seconds = 30
[gateway]
host = "127.0.0.1"
port = {port}
{ping_interval}{panel_dir}[agents]
[[agents.list]]
id = "main"
default = true
name = "Phase9 QA"
[memory]
enabled = false
[memory.dreaming]
enabled = false
[memory.profile]
enabled = false
[memory.embedding]
providers = []
active_provider_id = ""
[cron]
enabled = false
[heartbeat]
enabled = false
[mcp]
enabled = false
[acp]
enabled = false
[evolution]
enabled = false
[skills]
enabled = false
'''


@contextmanager
def isolated_gateway(binary, output, *, mid_turn_steering=True, fixture=None, panel_web_dir=None):
    from nsh_panel_launcher import file_sha256

    output.mkdir(parents=True, exist_ok=True)
    children = []
    streams = []
    record = {"status": "STARTING", "children": []}
    temporary = tempfile.TemporaryDirectory(prefix="p9-gateway-", dir="/tmp")
    with temporary as directory:
        root = Path(directory)
        home, aleph = root / "home", root / "aleph"
        home.mkdir()
        aleph.mkdir()
        env = os.environ | {"HOME": str(home), "ALEPH_HOME": str(aleph), "TMPDIR": str(root)}
        port, provider_port = free_port(), free_port()
        while provider_port == port:
            provider_port = free_port()
        if 18790 in (port, provider_port):
            raise RuntimeError("fixture_must_not_use_default_gateway_port")
        (aleph / "config.toml").write_text(
            panel_fixture_config(port, provider_port, mid_turn_steering=mid_turn_steering, panel_web_dir=panel_web_dir),
            encoding="utf-8",
        )
        try:
            commands = [
                [sys.executable, str(Path(__file__).with_name("nsh_panel_provider.py")), "--port", str(provider_port), "--record", str(output / "model-requests.jsonl")],
                [str(binary), "--port", str(port), "start"],
            ]
            for name, argv in zip(["model", "gateway"], commands):
                stream = (output / f"{name}.log").open("wb")
                streams.append(stream)
                child = subprocess.Popen(argv, cwd=root, env=env, stdout=stream, stderr=subprocess.STDOUT, start_new_session=True)
                children.append(child)
                record["children"].append({"name": name, "argv": argv, "pid": child.pid, "cwd": str(root)})
            deadline = time.monotonic() + 90
            while time.monotonic() < deadline and children[-1].poll() is None:
                try:
                    with urlopen(f"http://127.0.0.1:{port}/health", timeout=1) as response:
                        if response.status == 200:
                            break
                except OSError:
                    pass
                time.sleep(0.1)
            else:
                raise RuntimeError("owned_gateway_did_not_become_ready")
            gateway = {"kind": "production_gateway", "isolated": True, "url": f"http://127.0.0.1:{port}/", "binary": str(binary), "binary_sha256": file_sha256(binary), "pid": children[-1].pid, "model_endpoint": "deterministic_protocol_fixture"}
            gateway["panel_assets"] = capture_panel_assets(gateway["url"], output / "served-assets")
            receipt = output / "gateway.json"
            receipt.write_text(json.dumps(gateway, indent=2) + "\n")
            record["status"] = "READY"
            if fixture is not None:
                fixture.update(root=root, env=env.copy())
            yield receipt
        finally:
            primary_error = sys.exc_info()[0] is not None
            if record.get("status") == "READY":
                try:
                    record["panel_assets_unchanged"] = panel_assets_unchanged(gateway["url"], gateway["panel_assets"])
                except (OSError, ValueError) as error:
                    record["panel_assets_unchanged"] = False
                    record["panel_assets_error"] = {"type": type(error).__name__, "reason": str(error)}
            for child, metadata in reversed(list(zip(children, record["children"]))):
                forced = False
                if child.poll() is None:
                    try:
                        os.killpg(child.pid, signal.SIGTERM)
                    except ProcessLookupError:
                        pass
                    try:
                        child.wait(timeout=30)
                    except subprocess.TimeoutExpired:
                        forced = True
                        try:
                            os.killpg(child.pid, signal.SIGKILL)
                        except ProcessLookupError:
                            pass
                        child.wait()
                metadata.update(exit_code=child.returncode, forced=forced)
            for stream in streams:
                stream.close()
            temporary.cleanup()
            record["fixture_removed"] = not root.exists()
            (output / "gateway-cleanup.json").write_text(json.dumps(record, indent=2) + "\n")
            if not primary_error and record.get("status") == "READY" and not record.get("panel_assets_unchanged"):
                raise RuntimeError("served_panel_assets_changed_during_runtime")
