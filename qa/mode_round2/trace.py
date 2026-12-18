"""Bounded, payload-free observations for one opt-in live trial."""

import atexit
import sys
import threading
import time
from contextlib import contextmanager


class Trace:
    shutdown_timeout = 45

    def __init__(self, sink, limit=256):
        self.sink = sink
        self.limit = limit
        self.rows = []
        self.dropped = 0
        self.active = 0
        self.closed = False
        self.local = threading.local()
        self.condition = threading.Condition()

    def record(self, *fields):
        with self.condition:
            if self.closed:
                raise RuntimeError("trace already closed")
            if len(self.rows) >= self.limit:
                self.dropped += 1
                return
            self.rows.append((getattr(self.local, "request", None), time.perf_counter_ns(), *fields))

    @contextmanager
    def request(self, number):
        with self.condition:
            self.local.request = number
            self.record("received")
            self.active += 1
        try:
            yield
        except Exception as error:
            self.record("failed", type(error).__name__)
            raise
        finally:
            del self.local.request
            with self.condition:
                self.active -= 1
                self.condition.notify_all()

    def wait_for_requests(self, deadline):
        with self.condition:
            if self.closed or not self.condition.wait_for(
                lambda: not self.active, timeout=deadline - time.monotonic()
            ):
                raise RuntimeError("trace shutdown incomplete")

    def finish(self, *, trailer=(), deadline=None):
        if deadline is None:
            deadline = time.monotonic() + self.shutdown_timeout
        with self.condition:
            self.wait_for_requests(deadline)
            # Client exits delimit trials in live_report. Keep late request events inside.
            for line in trailer:
                self.record(line)
            self.closed = True

        errors = []

        def drain():
            try:
                for row in self.rows:
                    if time.monotonic() >= deadline:
                        return
                    self.sink(row)
            except BaseException as error:
                errors.append(error)

        output = sys.stdout
        writer = threading.Thread(target=drain, daemon=True)
        writer.start()
        writer.join(max(0, deadline - time.monotonic()))
        timed_out = writer.is_alive()
        if timed_out:
            # Python flushes stdout after atexit, even if a daemon holds its buffer lock.
            @atexit.register
            def skip_blocked_flush():
                if writer.is_alive() and sys.stdout is output:
                    sys.stdout = None

        if timed_out or time.monotonic() >= deadline:
            raise TimeoutError("trace sink shutdown incomplete")
        if errors:
            raise errors[0]
        if self.dropped:
            raise RuntimeError(f"trace dropped {self.dropped} events")
