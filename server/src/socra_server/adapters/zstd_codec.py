"""Zstandard with a size cap: the standard library from Python 3.14, the zstandard package before."""
from __future__ import annotations

try:  # Python 3.14+
    from compression import zstd as _stdlib_zstd
except ImportError:  # pragma: no cover - exercised on Python < 3.14
    _stdlib_zstd = None
    import zstandard as _zstandard

MAGIC = b"\x28\xb5\x2f\xfd"
_CHUNK = 1024


class ZstdError(ValueError):
    """The data is not a valid zstd frame, or it expands past the allowed size."""


def is_zstd(data: bytes) -> bool:
    return data[:4] == MAGIC


def decompress(data: bytes, limit: int) -> bytes:
    """The first frame of ``data`` decompressed; raises ZstdError past ``limit`` bytes."""
    try:
        if _stdlib_zstd is not None:
            decompressor = _stdlib_zstd.ZstdDecompressor()
            out = decompressor.decompress(data, max_length=limit + 1)
            if len(out) <= limit and not decompressor.eof:
                raise ZstdError("truncated zstd data")
        else:
            # No max_length here: small input chunks bound what one call can expand to
            # (about 43 MB per KiB at zstd's highest ratio) before the size check runs.
            decompressor = _zstandard.ZstdDecompressor().decompressobj()
            buffer = bytearray()
            for start in range(0, len(data), _CHUNK):
                buffer += decompressor.decompress(data[start:start + _CHUNK])
                if len(buffer) > limit or decompressor.eof:
                    break
            out = bytes(buffer)
            if len(out) <= limit and not decompressor.eof:
                raise ZstdError("truncated zstd data")
    except ZstdError:
        raise
    except Exception as exc:
        raise ZstdError(f"invalid zstd data: {exc}") from exc
    if len(out) > limit:
        raise ZstdError(f"zstd data expands past {limit} bytes")
    return out


def compress(data: bytes) -> bytes:
    if _stdlib_zstd is not None:
        return _stdlib_zstd.compress(data)
    return _zstandard.ZstdCompressor().compress(data)
