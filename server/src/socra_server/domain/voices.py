"""Voice domain model and catalogue."""
from __future__ import annotations

from dataclasses import dataclass

from socra_server.domain.speech import (
    SPEECH_VOICE_ID,
    SPEECH_VOICE_LABEL,
    SPEECH_VOICE_LENGTH_SCALE,
    SPEECH_VOICE_MODEL,
    SPEECH_VOICE_SPEAKER,
)


@dataclass(frozen=True)
class Voice:
    id: str
    label: str
    model: str  # Piper model path in the Hugging Face repo, without extension
    length_scale: float  # Piper pace: above 1 is slower
    speaker: int | None = None  # speaker id inside a multi-speaker model


VOICES: tuple[Voice, ...] = (
    Voice(
        id=SPEECH_VOICE_ID,
        label=SPEECH_VOICE_LABEL,
        model=SPEECH_VOICE_MODEL,
        length_scale=SPEECH_VOICE_LENGTH_SCALE,
        speaker=SPEECH_VOICE_SPEAKER,
    ),
)

DEFAULT_VOICE_ID = SPEECH_VOICE_ID

_VOICES_BY_ID: dict[str, Voice] = {v.id: v for v in VOICES}


def get_voice(voice_id: object) -> Voice | None:
    """Return the Voice matching voice_id, or None if unknown or not a string."""
    if not isinstance(voice_id, str):
        return None
    return _VOICES_BY_ID.get(voice_id)


@dataclass(frozen=True)
class SpeakingSpeed:
    id: str
    label: str
    multiplier: float  # applied to voice.length_scale (above 1 is slower)


SPEAKING_SPEEDS: tuple[SpeakingSpeed, ...] = (
    SpeakingSpeed(id="normal", label="Normal", multiplier=1.0),
    SpeakingSpeed(id="relaxed", label="Relaxed", multiplier=1.15),
    SpeakingSpeed(id="slow", label="Slow", multiplier=1.3),
)

DEFAULT_SPEAKING_SPEED_ID = "normal"
SPEAKING_SPEED_PREFERENCE_KEY = "socra_speaking_speed"

_SPEAKING_SPEEDS_BY_ID: dict[str, SpeakingSpeed] = {s.id: s for s in SPEAKING_SPEEDS}


def get_speaking_speed(speed_id: object) -> SpeakingSpeed | None:
    """Return the SpeakingSpeed matching speed_id, or None if unknown or not a string."""
    if not isinstance(speed_id, str):
        return None
    return _SPEAKING_SPEEDS_BY_ID.get(speed_id)
