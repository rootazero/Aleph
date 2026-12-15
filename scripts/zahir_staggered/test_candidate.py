import unittest
from test_gate import compiled, verify_bytes


class ArtifactTests(unittest.TestCase):
    def test_bytes(self):
        oracle = b'{"cursor":1,"rows":[{"schema":1},{"schema":2}]}'
        verify_bytes(oracle, oracle)
        for wrong in (
            b"",
            oracle.replace(b'cursor":1', b'cursor":2'),
            oracle.replace(b'"schema":2', b""),
            oracle.replace(b'1},{"schema":2', b'2},{"schema":1'),
        ):
            with self.assertRaises(ValueError):
                verify_bytes(oracle, wrong)
        with self.assertRaises(ValueError):
            verify_bytes(b"", b"")

    def test_cached_binary(self):
        cached = "test gateway::handlers::capabilities::r7_wire_identity ... ok\ntest result: ok. 24 passed; 0 failed; 6 ignored;"
        stamp = "   Compiling alephcore v26.9.1 (/tmp/C-test)\n"
        for text in (
            cached,
            stamp + cached,
            stamp.replace("C-test", "B2-test") + cached,
        ):
            with self.assertRaises(ValueError):
                compiled(text, "C-test")
        compiled(
            stamp
            + "test gateway::handlers::capabilities::r7_spelling ... ok\n"
            + cached,
            "C-test",
        )
