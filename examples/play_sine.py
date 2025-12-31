import math
import time
from array import array
from typing import Optional

import cpal


def main() -> None:
    host = cpal.default_host()
    device = host.default_output_device()
    if device is None:
        raise RuntimeError("no default output device")

    cfg = device.default_output_config()

    phase = 0.0
    freq_hz = 440.0

    def out_cb(expected_bytes: int, info: dict) -> Optional[bytes]:
        nonlocal phase

        fmt = info["sample_format"]
        channels = int(info["channels"])
        sample_rate = int(info["sample_rate"])
        frames = int(info["frames"])

        if frames <= 0 or channels <= 0:
            return None

        if fmt == "f32":
            out = array("f")
            for _ in range(frames):
                s = math.sin(phase * 2.0 * math.pi)
                phase += freq_hz / sample_rate
                if phase >= 1.0:
                    phase -= 1.0
                for _ch in range(channels):
                    out.append(float(s * 0.2))
            return out.tobytes()

        if fmt == "i16":
            out = array("h")
            for _ in range(frames):
                s = math.sin(phase * 2.0 * math.pi)
                phase += freq_hz / sample_rate
                if phase >= 1.0:
                    phase -= 1.0
                v = int(max(-1.0, min(1.0, s * 0.2)) * 32767.0)
                for _ch in range(channels):
                    out.append(v)
            return out.tobytes()

        # For other formats, just output silence (the Rust side fills equilibrium correctly).
        return None

    stream = device.build_output_stream(cfg, out_cb)
    stream.play()
    print("playing 440Hz sine for 2s...")
    time.sleep(2.0)
    stream.close()


if __name__ == "__main__":
    main()
