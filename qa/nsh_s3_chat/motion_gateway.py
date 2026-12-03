"""Serve the chat motion fixture from an isolated loopback Gateway."""
import argparse
import os
from pathlib import Path
import socket
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'nsh_s2_shell'))
from run import Gateway, pairing_ticket, write_config
from fixture_provider import install


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=lambda value: Path(value).resolve(strict=True))
    parser.add_argument('panel_web', type=lambda value: Path(value).resolve())
    parser.add_argument('out', type=lambda value: Path(value).resolve())
    parser.add_argument('--port', type=int, default=0)
    parser.add_argument('--tls', action='store_true', help='enable native Gateway HTTPS and write its certificate to out')
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=False)
    with socket.socket() as listener:
        listener.bind(('127.0.0.1', args.port))
        port = listener.getsockname()[1]

    with tempfile.TemporaryDirectory(prefix='aleph-chat-motion-') as directory:
        root = Path(directory)
        home = root / 'home'
        roaming, local = home / 'AppData' / 'Roaming', home / 'AppData' / 'Local'
        roaming.mkdir(parents=True)
        local.mkdir()
        aleph = root / 'aleph'
        aleph.mkdir()
        write_config(aleph, port, args.panel_web, reverse_proxy=not args.tls)
        config = aleph / 'config.toml'
        text = config.read_text(encoding='utf-8').replace('[gateway]\n', '[gateway]\npanel_web_root = true\n')
        if not args.tls:
            text = text.replace('[gateway.trusted_proxy]\nenabled = true', '[gateway.trusted_proxy]\nenabled = false')
        config.write_text(text, encoding='utf-8')
        env = {key: value for key, value in os.environ.items() if not key.startswith('ALEPH_')}
        env.update(ALEPH_HOME=str(aleph), HOME=str(home), USERPROFILE=str(home),
                   APPDATA=str(roaming), LOCALAPPDATA=str(local), NO_PROXY='127.0.0.1,localhost')
        provider = install(aleph, *(args.out / file for file in ('ready', 'release', 'web-release', 'provider.log')))
        with (args.out / 'gateway.log').open('w', encoding='utf-8') as log:
            gateway = Gateway(args.server, root, env, port, log)
            try:
                gateway.start()
                (args.out / 'port').write_text(str(port), encoding='utf-8')
                (args.out / 'profile').write_text(str(aleph), encoding='utf-8')
                if args.tls:
                    certificate = (aleph / 'data/tls/cert.pem').read_text(encoding='utf-8')
                    (args.out / 'certificate').write_text(certificate, encoding='utf-8')
                    ticket = pairing_ticket(gateway.server, root, env)
                    (args.out / 'ticket').write_text(ticket, encoding='utf-8')
                while not (args.out / 'stop').exists() and gateway.child.poll() is None:
                    time.sleep(0.2)
            finally:
                if gateway.child is not None:
                    gateway.stop()
                provider.shutdown()
                provider.server_close()


if __name__ == '__main__':
    main()
