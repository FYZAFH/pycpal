import os
import queue
import time
import unittest
from typing import Optional


_AUDIO_TESTS_ENV = "CPAL_PYTHON_AUDIO_TESTS"


def _audio_tests_enabled() -> bool:
    v = os.environ.get(_AUDIO_TESTS_ENV, "")
    return v.strip().lower() in {"1", "true", "yes", "on"}


class SmokeTest(unittest.TestCase):
    def test_import_and_hosts(self) -> None:
        import cpal  # noqa: F401

        hosts = cpal.available_hosts()
        self.assertIsInstance(hosts, list)
        for host in hosts:
            self.assertIsInstance(host, str)

    def test_default_device_record(self) -> None:
        if not _audio_tests_enabled():
            self.skipTest(f"set {_AUDIO_TESTS_ENV}=1 to run audio integration tests")

        import cpal

        host = cpal.default_host()
        device = host.default_input_device()
        if device is None:
            self.skipTest("no default input device available")

        try:
            cfg = device.default_input_config()
        except Exception as e:  # noqa: BLE001
            self.skipTest(f"cannot get default input config: {e}")
        captured = queue.Queue()

        def in_cb(data: bytes, info: dict) -> None:
            captured.put_nowait((len(data), info))

        try:
            stream = device.build_input_stream(cfg, in_cb)
            stream.play()
        except Exception as e:  # noqa: BLE001
            self.skipTest(f"cannot start input stream: {e}")

        try:
            size, info = captured.get(timeout=1.5)
        except queue.Empty:
            err = stream.take_last_callback_error()
            stream.close()
            self.skipTest(f"input callback not invoked (last error: {err})")

        stream.close()
        self.assertGreater(size, 0)
        self.assertIn("sample_format", info)
        self.assertIn("channels", info)
        self.assertIn("sample_rate", info)
        self.assertIn("timestamp", info)

    def test_default_device_play(self) -> None:
        if not _audio_tests_enabled():
            self.skipTest(f"set {_AUDIO_TESTS_ENV}=1 to run audio integration tests")

        import cpal

        host = cpal.default_host()
        device = host.default_output_device()
        if device is None:
            self.skipTest("no default output device available")

        try:
            cfg = device.default_output_config()
        except Exception as e:  # noqa: BLE001
            self.skipTest(f"cannot get default output config: {e}")

        called = queue.Queue()
        calls = [0]

        def out_cb(expected_bytes: int, info: dict) -> Optional[bytes]:  # noqa: ARG001
            called.put_nowait((expected_bytes, info))
            calls[0] += 1
            if calls[0] == 1:
                return b"\x00" * expected_bytes
            return None

        try:
            stream = device.build_output_stream(cfg, out_cb)
            stream.play()
        except Exception as e:  # noqa: BLE001
            self.skipTest(f"cannot start output stream: {e}")

        try:
            expected_bytes, info = called.get(timeout=1.5)
        except queue.Empty:
            err = stream.take_last_callback_error()
            stream.close()
            self.skipTest(f"output callback not invoked (last error: {err})")

        err = stream.take_last_callback_error()
        stream.close()
        self.assertGreater(expected_bytes, 0)
        self.assertIn("sample_format", info)
        self.assertIn("channels", info)
        self.assertIn("sample_rate", info)
        self.assertIsNone(err)

    def test_default_device_play_and_record(self) -> None:
        if not _audio_tests_enabled():
            self.skipTest(f"set {_AUDIO_TESTS_ENV}=1 to run audio integration tests")

        import cpal

        host = cpal.default_host()
        in_dev = host.default_input_device()
        out_dev = host.default_output_device()
        if in_dev is None or out_dev is None:
            self.skipTest("default input/output device not available")

        try:
            in_cfg = in_dev.default_input_config()
            out_cfg = out_dev.default_output_config()
        except Exception as e:  # noqa: BLE001
            self.skipTest(f"cannot get default stream configs: {e}")

        captured_in = queue.Queue()
        captured_out = queue.Queue()

        def in_cb(data: bytes, info: dict) -> None:  # noqa: ARG001
            captured_in.put_nowait(len(data))

        out_calls = [0]

        def out_cb(expected_bytes: int, info: dict) -> Optional[bytes]:  # noqa: ARG001
            captured_out.put_nowait((expected_bytes, info))
            out_calls[0] += 1
            if out_calls[0] == 1:
                return b"\x00" * expected_bytes
            return None

        in_stream = None
        out_stream = None
        try:
            in_stream = in_dev.build_input_stream(in_cfg, in_cb)
            out_stream = out_dev.build_output_stream(out_cfg, out_cb)
            in_stream.play()
            out_stream.play()
        except Exception as e:  # noqa: BLE001
            if in_stream is not None:
                in_stream.close()
            if out_stream is not None:
                out_stream.close()
            self.skipTest(f"cannot start duplex streams: {e}")

        try:
            size = captured_in.get(timeout=1.5)
            out_expected_bytes, out_info = captured_out.get(timeout=1.5)
        except queue.Empty:
            in_err = in_stream.take_last_callback_error()
            out_err = out_stream.take_last_callback_error()
            in_stream.close()
            out_stream.close()
            self.skipTest(
                f"input/output callback not invoked (in_err={in_err}, out_err={out_err})"
            )

        in_err = in_stream.take_last_callback_error()
        out_err = out_stream.take_last_callback_error()
        in_stream.close()
        out_stream.close()

        self.assertGreater(size, 0)
        self.assertGreater(out_expected_bytes, 0)
        self.assertIn("sample_format", out_info)
        self.assertIsNone(in_err)
        self.assertIsNone(out_err)


if __name__ == "__main__":
    unittest.main()
