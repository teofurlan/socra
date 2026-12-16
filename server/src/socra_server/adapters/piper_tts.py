"""Piper TTS adapter: speaks the reply with the catalogue voice (glossary terms in English phonemes when the language asks)."""
from __future__ import annotations

import io
import logging
import math
import os
import threading
import wave
from pathlib import Path
from typing import TYPE_CHECKING, Any, Callable

from socra_server.domain.glossary import load_glossary, speech_segments
from socra_server.domain.speakable import speakable_text
from socra_server.domain.speech import SPEECH_ENGLISH_TERMS, TERM_PHONEME_LANGUAGE
from socra_server.domain.voices import (
    DEFAULT_SPEAKING_SPEED_ID,
    DEFAULT_VOICE_ID,
    SPEAKING_SPEED_PREFERENCE_KEY,
    SpeakingSpeed,
    Voice,
    get_speaking_speed,
    get_voice,
)

if TYPE_CHECKING:
    from socra_server.adapters.preferences_file import PreferencesFile

logger = logging.getLogger(__name__)

MODEL_REPO = "rhasspy/piper-voices"
# Silence put before every clip. The page's audio output can lose the first few tens of
# milliseconds when sound starts after a pause; English Piper voices speak from their first
# samples, so without this lead-in the first phoneme is cut (daniela's own 30-75 ms of
# silence used to hide it).
LEAD_IN_MS = 80
LENGTH_SCALE_ENV = "SOCRA_TTS_LENGTH_SCALE"


def _voice_stack_dir() -> Path:
    env = os.environ.get("VOICE_STACK_DIR")
    if env:
        return Path(env).resolve()
    # server/src/socra_server/adapters/piper_tts.py -> repo root is 4 levels up
    repo_root = Path(__file__).resolve().parents[4]
    return (repo_root / "voice").resolve()


def _download_voice(voice: Voice) -> Any:
    """Fetch (or reuse from the Hugging Face cache) and load a Piper model."""
    from huggingface_hub import hf_hub_download
    from piper import PiperVoice

    onnx_path = hf_hub_download(MODEL_REPO, f"{voice.model}.onnx")
    hf_hub_download(MODEL_REPO, f"{voice.model}.onnx.json")  # must sit next to the model
    return PiperVoice.load(onnx_path)


def _length_scale(voice: Voice, speed: SpeakingSpeed | None = None) -> float:
    """The catalogue pace scaled by ``speed``, unless SOCRA_TTS_LENGTH_SCALE holds a valid override."""
    if speed is None or speed.multiplier == 1.0:
        scaled = voice.length_scale
    else:
        scaled = round(voice.length_scale * speed.multiplier, 6)
    raw = os.environ.get(LENGTH_SCALE_ENV)
    if raw is None or not raw.strip():
        return scaled
    try:
        value = float(raw)
    except ValueError:
        value = math.nan
    if not math.isfinite(value) or value <= 0:
        logger.warning("Ignoring invalid %s=%r; using %s", LENGTH_SCALE_ENV, raw, scaled)
        return scaled
    return value


class PiperTTS:
    """Lazy-loading Piper TTS adapter.

    Call ``load()`` in a background thread before first use. ``voice_loader``,
    ``phonemizer``, ``glossary_path`` and ``preferences`` are seams for tests; by
    default they use the real model download, espeak and the voice stack's terms.json.
    """

    def __init__(
        self,
        voice_loader: Callable[[Voice], Any] | None = None,
        phonemizer: Any | None = None,
        glossary_path: Path | str | None = None,
        preferences: PreferencesFile | None = None,
    ) -> None:
        self._voice_loader = voice_loader or _download_voice
        self._phonemizer = phonemizer
        self._glossary_path = glossary_path
        self._preferences = preferences
        self._preferences_sig: tuple[int, int, int] | None = None
        # The stored speed this process last read from or wrote to the file (None: no key).
        self._disk_speed: str | None = None
        self._glossary: dict[str, str] = {}
        self._voice_id: str = DEFAULT_VOICE_ID
        self._speaking_speed_id: str = DEFAULT_SPEAKING_SPEED_ID
        self._voices: dict[str, Any] = {}
        self._loaded = False
        self._lock = threading.Lock()
        self._prefs_lock = threading.Lock()
        if self._preferences is not None:
            self._sync_speaking_speed_from_preferences(force=True)

    def load(self) -> None:
        """Load the current voice and the glossary.  Must be called from a background thread."""
        if SPEECH_ENGLISH_TERMS and self._phonemizer is None:
            from piper.phonemize_espeak import EspeakPhonemizer

            self._phonemizer = EspeakPhonemizer()
        path = self._glossary_path or _voice_stack_dir() / "pi_voice" / "terms.json"
        self._glossary = load_glossary(path)
        self._piper_voice(self._current_voice())
        self._loaded = True

    @property
    def voice_id(self) -> str:
        """Current voice ID."""
        return self._voice_id

    def set_voice(self, voice_id: object) -> bool:
        """Set the current voice. Returns False if unknown, True otherwise."""
        voice = get_voice(voice_id)
        if voice is None:
            return False
        self._voice_id = voice.id
        return True

    @property
    def speaking_speed(self) -> str:
        """Current speaking speed ID."""
        return self._speaking_speed_id

    def set_speaking_speed(self, speed_id: object) -> bool:
        """Set the current speaking speed. Returns False if unknown, True otherwise."""
        speed = get_speaking_speed(speed_id)
        if speed is None:
            return False
        self._speaking_speed_id = speed.id
        return True

    def refresh_speaking_speed(self) -> None:
        """Re-read the speaking speed from the shared preferences file.

        Blocks on file I/O, so call it off the event loop. A failed read keeps the
        speed held in memory.
        """
        self._sync_speaking_speed_from_preferences()

    def save_speaking_speed(self, speed_id: object) -> bool:
        """Set the speaking speed and store it in the shared preferences file.

        Blocks on file I/O, so call it off the event loop. Remembering what this
        process wrote lets the disk sync tell another process's change of the
        speed from an unrelated preference write. Returns False if unknown.
        """
        speed = get_speaking_speed(speed_id)
        if speed is None:
            return False
        self._speaking_speed_id = speed.id
        if self._preferences is None:
            return True
        with self._prefs_lock:
            # A sync that read the file just before this lock must not undo the choice.
            self._speaking_speed_id = speed.id
            try:
                self._preferences.update({SPEAKING_SPEED_PREFERENCE_KEY: speed.id})
            except OSError:
                logger.warning("Could not store speaking speed in %s", self._preferences.path, exc_info=True)
                return True
            self._disk_speed = speed.id
        return True

    @property
    def glossary_terms(self) -> list[str]:
        """Written glossary terms (loaded after load()), used to prime the recognizer."""
        return list(self._glossary)

    def synthesize(self, text: str) -> bytes:
        """Return WAV bytes, or b"" when nothing is speakable.  Raises RuntimeError if not yet loaded."""
        if not self._loaded:
            raise RuntimeError("PiperTTS not loaded — call load() first")
        spoken = speakable_text(text)
        if not spoken:
            return b""

        from piper import SynthesisConfig

        self._sync_speaking_speed_from_preferences()
        voice = self._current_voice()
        speed = self._current_speaking_speed()
        piper_voice = self._piper_voice(voice)
        buffer = io.BytesIO()
        with wave.open(buffer, "wb") as wav_file:
            piper_voice.synthesize_wav(
                self._with_english_phonemes(spoken) if SPEECH_ENGLISH_TERMS else spoken,
                wav_file,
                syn_config=SynthesisConfig(length_scale=_length_scale(voice, speed), speaker_id=voice.speaker),
            )
        return _with_lead_in(buffer.getvalue())

    def _current_voice(self) -> Voice:
        voice = get_voice(self._voice_id)
        assert voice is not None  # set_voice only accepts catalogue ids
        return voice

    def _current_speaking_speed(self) -> SpeakingSpeed:
        speed = get_speaking_speed(self._speaking_speed_id)
        assert speed is not None  # only catalogue ids are ever stored here
        return speed

    def _sync_speaking_speed_from_preferences(self, *, force: bool = False) -> None:
        """Refresh speaking speed when the shared preferences file changes on disk."""
        if self._preferences is None:
            return
        with self._prefs_lock:
            try:
                st = self._preferences.path.stat()
                sig: tuple[int, int, int] | None = (st.st_mtime_ns, st.st_ino, st.st_size)
            except FileNotFoundError:
                sig = None
            except OSError:
                return
            if not force and sig == self._preferences_sig:
                return
            if sig is None:
                self._preferences_sig = None
                self._follow_disk_speed(None)
                return
            try:
                prefs = self._preferences.read()
            except (OSError, ValueError):
                logger.warning("Could not read speaking speed from %s", self._preferences.path, exc_info=True)
                return
            self._preferences_sig = sig
            self._follow_disk_speed(prefs.get(SPEAKING_SPEED_PREFERENCE_KEY))

    def _follow_disk_speed(self, stored: str | None) -> None:
        """Adopt the stored speed only when it differs from the one this process last
        read or wrote, so an unrelated preference write never undoes a speed chosen
        here. An unknown or removed value means Normal. Call with ``_prefs_lock`` held."""
        if stored == self._disk_speed:
            return
        self._disk_speed = stored
        speed = get_speaking_speed(stored)
        self._speaking_speed_id = speed.id if speed is not None else DEFAULT_SPEAKING_SPEED_ID

    def _piper_voice(self, voice: Voice) -> Any:
        with self._lock:
            if voice.id not in self._voices:
                self._voices[voice.id] = self._voice_loader(voice)
            return self._voices[voice.id]

    def _with_english_phonemes(self, text: str) -> str:
        """Keep the text as written and inline each glossary match as Piper raw phonemes."""
        parts = []
        for segment in speech_segments(text, self._glossary):
            if segment["language"] == TERM_PHONEME_LANGUAGE:
                phonemes = self._phonemes(segment["spoken"])
                parts.append(f"[[ {phonemes} ]]" if phonemes else segment["text"])
            else:
                # Piper reads [[ ... ]] as raw phonemes: only the glossary may use it.
                parts.append(segment["text"].replace("[[", ""))
        return "".join(parts)

    def _phonemes(self, spoken: str) -> str:
        sentences = self._phonemizer.phonemize(TERM_PHONEME_LANGUAGE, spoken) or []
        return " ".join("".join(sentence) for sentence in sentences).strip()


def _with_lead_in(wav_bytes: bytes) -> bytes:
    """Return the same WAV with LEAD_IN_MS of silence before its first sample."""
    with wave.open(io.BytesIO(wav_bytes), "rb") as source:
        params = source.getparams()
        frames = source.readframes(source.getnframes())
    lead = round(params.framerate * LEAD_IN_MS / 1000)
    buffer = io.BytesIO()
    with wave.open(buffer, "wb") as padded:
        padded.setnchannels(params.nchannels)
        padded.setsampwidth(params.sampwidth)
        padded.setframerate(params.framerate)
        padded.writeframes(bytes(lead * params.nchannels * params.sampwidth) + frames)
    return buffer.getvalue()
