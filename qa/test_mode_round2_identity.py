import json
import queue
import unittest
from unittest.mock import Mock, patch

from mode_round2 import live


def events(command, parts=("work",), final="work", model="test", stop="stop"):
    user = {"role": "user", "content": [{"type": "text", "text": command["message"]}]}
    assistant = {"role": "assistant", "provider": "provider", "model": model}
    yield {"type": "response", "command": "prompt", "id": command.get("id"),
           "success": True, "data": {"disposition": "started"}}
    yield {"type": "agent_start"}
    yield {"type": "turn_start"}
    yield {"type": "message_start", "message": user}
    yield {"type": "message_end", "message": user}
    yield {"type": "message_start", "message": assistant}
    for part in parts:
        yield {"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": part}}
    yield {"type": "message_end", "message": {
        **assistant, "stopReason": stop, "content": [{"type": "text", "text": final}],
    }}
    yield {"type": "turn_end"}
    yield {"type": "agent_end", "willRetry": False}
    yield {"type": "agent_settled", "aborted": False}


def client(replay):
    job = object.__new__(live.Inference)
    job.trace = live.Trace(lambda _: None)
    job.q = queue.Queue()

    def send(command):
        for event in replay(command):
            job.q.put(event)

    job.send = Mock(side_effect=send)
    return job


@patch.object(live, "MODEL", "provider/test")
class PromptIdentity(unittest.TestCase):
    def test_invalid_update_never_reaches_classification_or_execution(self):
        wrong = {"role": "assistant", "provider": "other", "model": "test"}
        for key in ("message", "partial", "error", "aborted"):
            def replay(command):
                stream = list(events(command))
                update = stream[6]
                if key == "message":
                    update[key] = wrong
                elif key == "partial":
                    update["assistantMessageEvent"][key] = wrong
                else:
                    stream.insert(6, {"type": "message_update", "assistantMessageEvent": {"type": key}})
                return stream

            for kind in ("route", "execution"):
                with self.subTest(key=key, kind=kind), self.assertRaises(ValueError):
                    job = client(replay)
                    if kind == "route":
                        job.route("notice")
                    else:
                        next(job.stream("notice", kind))

    def test_optional_system_envelope_precedes_user_exactly_once(self):
        system = [{"type": name, "message": {"role": "system"}}
                  for name in ("message_start", "message_end")]

        def replay(extra):
            def emit(command):
                stream = list(events(command))
                return stream[:3] + extra + stream[3:]
            return client(emit)

        self.assertEqual(replay(system).route("notice"), "work")
        for invalid in (system[:1], system[1:], system * 2):
            with self.assertRaises(ValueError):
                replay(invalid).route("notice")

    def test_state_handshake_rejects_wrong_id_or_residual_run(self):
        for event in ({"type": "response", "command": "get_state", "success": True, "id": "other"},
                      {"type": "agent_start"}):
            with self.subTest(event=event), patch.object(live.subprocess, "Popen") as popen:
                popen.return_value.returncode = 0
                popen.return_value.stdout = [json.dumps(event)]
                with self.assertRaises(ValueError):
                    live.Inference(Mock())

    def test_each_prompt_has_a_distinct_id(self):
        job = client(events)
        for _ in range(2):
            self.assertEqual(job.route("fixture"), "work")
        ids = [call.args[0].get("id") for call in job.send.call_args_list]
        self.assertTrue(all(ids))
        self.assertNotEqual(*ids)

    def test_invalid_response_even_when_text_is_valid(self):
        for change in ({"success": False}, {"id": "stale"}, {"id": None},
                       {"command": "get_state"}, {"data": {"disposition": "queued"}}):
            def replay(command):
                ack, *run = events(command)
                return [*run, {**ack, **change}]

            with self.subTest(change=change), self.assertRaises(ValueError):
                client(replay).route("fixture")

    def test_residual_events(self):
        job = client(events)
        for event in events({"message": "fixture"}):
            job.q.put(event)
        with self.assertRaises(ValueError):
            job.route("fixture")
        job.send.assert_not_called()

    def test_reject_unrelated_or_duplicate_events(self):
        def replay(command):
            ack, *run = events(command)
            update = next(e for e in run if e["type"] == "message_update")
            terminal = next(e for e in run if e["type"] == "message_end" and e["message"]["role"] == "assistant")
            if case == "untyped user":
                return [ack, run[0], run[1], {"type": "user_start"}, {"type": "user_end"}, *run[4:]]
            if case == "wrong user":
                return [ack, *list(events({"message": "another"}))[1:]]
            if case == "early text":
                run.remove(update)
                return [ack, update, *run]
            if case == "wrong provider":
                terminal["message"]["provider"] = "other"
            if case == "duplicate terminal":
                run.insert(run.index(terminal), terminal)
            if case == "after settlement":
                run.append(terminal)
            if case == "aborted":
                run[-1]["aborted"] = True
            return [ack, *run]

        for case in ("untyped user", "wrong user", "early text", "wrong provider", "duplicate terminal",
                     "after settlement", "aborted"):
            with self.subTest(case=case), self.assertRaises(ValueError):
                client(replay).route("fixture")

    def test_late_failure_terminates_execution(self):
        def replay(command):
            ack, *run = events(command)
            return [*run, {**ack, "success": False}]

        stream = client(replay).stream("fixture", "execution")
        self.assertEqual(next(stream), "work")
        with self.assertRaises(ValueError):
            next(stream)

    def test_execution_streams_before_late_ack(self):
        def replay(command):
            ack, *run = events(command)
            yield from run
            yield ack

        job = client(replay)
        stream = job.stream("fixture", "execution")
        self.assertEqual(next(stream), "work")
        self.assertFalse(job.q.empty())
        self.assertEqual(list(stream), [])
        self.assertTrue(job.q.empty())
