from io import BytesIO
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import Mock

from fixture_provider import install


class FixtureProviderTests(unittest.TestCase):
    def test_only_expected_disconnects_end_the_request_quietly(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'config.toml').touch()
            with install(root, None, None, None, root / 'requests.log') as server:
                server.shutdown()
                peer = ('127.0.0.1', 12345)
                request = Mock()
                request.makefile.return_value.readline.side_effect = ConnectionResetError
                with self.subTest('read'):
                    server.finish_request(request, peer)

                post = b'POST /v1/messages HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}'
                request.makefile.return_value = BytesIO(post)
                request.sendall.side_effect = BrokenPipeError
                with self.subTest('write'):
                    server.finish_request(request, peer)

                request.makefile.return_value = BytesIO(post)
                request.sendall.side_effect = ConnectionAbortedError
                with self.assertRaises(ConnectionAbortedError):
                    server.finish_request(request, peer)
