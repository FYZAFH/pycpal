from __future__ import annotations

from dataclasses import dataclass
from typing import Literal, Optional

SampleFormat = Literal[
    "i8",
    "i16",
    "i24",
    "i32",
    "i64",
    "u8",
    "u16",
    "u24",
    "u32",
    "u64",
    "f32",
    "f64",
]


@dataclass(frozen=True, slots=True)
class StreamConfig:
    channels: int
    sample_rate: int
    buffer_size: Optional[int] = None

