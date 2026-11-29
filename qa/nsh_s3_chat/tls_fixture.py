"""Platform-neutral TLS configuration for the isolated native Remote QA Gateway."""

import json
from pathlib import Path
import subprocess

import importlib.util

HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location('s2_shell_tls', HERE.parent / 'nsh_s2_shell' / 'run.py')
s2 = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(s2)


def fixture_config(root, aleph, port, host, common_name=None):
    cert, key = root / 'gateway.crt', root / 'gateway.key'
    subprocess.run(
        ['openssl', 'req', '-new', '-x509', '-newkey', 'ec', '-pkeyopt',
         'ec_paramgen_curve:prime256v1', '-nodes', '-days', '1',
         '-subj', f'/CN={common_name or host}',
         '-addext', f'subjectAltName=IP:127.0.0.1,IP:{host}',
         '-out', str(cert), '-keyout', str(key)],
        check=True, capture_output=True, timeout=15,
    )
    s2.write_config(aleph, port, root / 'unused-web')
    config = aleph / 'config.toml'
    config.write_text(config.read_text().replace(
        '[gateway.tls]\nenabled = true',
        f'[gateway.tls]\nenabled = true\ncert_path = {json.dumps(str(cert))}\nkey_path = {json.dumps(str(key))}',
    ))
    config.write_text(config.read_text().replace('host = "127.0.0.1"', 'host = "0.0.0.0"'))
    return cert
