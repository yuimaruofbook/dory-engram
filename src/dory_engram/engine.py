"""ctypes wrapper for dory_engine.dll (Dory2.0 on llama.cpp)."""

from __future__ import annotations

import ctypes
import os
from pathlib import Path

import numpy as np

_LIB_NAME = "dory_engine.dll"


def _load_library(bin_dir: Path) -> ctypes.CDLL:
    bin_dir = Path(bin_dir).resolve()
    if not (bin_dir / _LIB_NAME).is_file():
        raise FileNotFoundError(
            f"{bin_dir / _LIB_NAME} not found; run tools/build_native.ps1 first"
        )
    if hasattr(os, "add_dll_directory"):
        os.add_dll_directory(str(bin_dir))
        # ggml-cuda.dll links cublas64_13.dll / cublasLt64_13.dll from CUDA 13.
        candidates = []
        if os.environ.get("CUDA_PATH"):
            candidates += [
                Path(os.environ["CUDA_PATH"]) / "bin",
                Path(os.environ["CUDA_PATH"]) / "bin" / "x64",
            ]
        candidates += list(
            Path(r"C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA").glob(
                "v*/bin/x64"
            )
        )
        for cand in candidates:
            if cand.is_dir():
                os.add_dll_directory(str(cand))
    lib = ctypes.CDLL(str(bin_dir / _LIB_NAME))

    c_int, c_int32, c_void_p, c_char_p = ctypes.c_int, ctypes.c_int32, ctypes.c_void_p, ctypes.c_char_p
    lib.de_last_error.restype = c_char_p
    lib.de_backend_init.argtypes = []
    lib.de_load.argtypes = [c_char_p, c_int32, c_int32, c_int32, c_int32]
    lib.de_load.restype = c_void_p
    lib.de_free.argtypes = [c_void_p]
    lib.de_free.restype = None
    lib.de_n_vocab.argtypes = [c_void_p]
    lib.de_n_vocab.restype = c_int32
    lib.de_tokenize.argtypes = [c_void_p, c_char_p, c_int32, c_int, c_int, ctypes.POINTER(c_int32), c_int32]
    lib.de_tokenize.restype = c_int32
    lib.de_decode.argtypes = [c_void_p, ctypes.POINTER(c_int32), c_int32]
    lib.de_decode.restype = ctypes.POINTER(ctypes.c_float)
    lib.de_reset.argtypes = [c_void_p]
    lib.de_reset.restype = None
    lib.de_piece.argtypes = [c_void_p, c_int32, ctypes.c_char_p, c_int32]
    lib.de_piece.restype = c_int32
    lib.de_is_eog.argtypes = [c_void_p, c_int32]
    lib.de_is_eog.restype = c_int32
    lib.de_backend_init()
    return lib


class DoryEngine:
    """One loaded Dory2.0 model/context. Single sequence, reset before each prompt."""

    def __init__(
        self,
        model_path: str | os.PathLike[str],
        *,
        bin_dir: str | os.PathLike[str],
        n_ctx: int = 4096,
        loops: int = 2,
        gpu_layers: int = -1,
        threads: int | None = None,
    ):
        if not 1 <= loops <= 4:
            raise ValueError("loops must be 1..4")
        self._lib = _load_library(Path(bin_dir))
        self._lib.de_last_error.restype = ctypes.c_char_p
        threads = threads or (os.cpu_count() or 4)
        self._handle = self._lib.de_load(
            os.fsencode(model_path), n_ctx, loops, gpu_layers, threads
        )
        if not self._handle:
            raise RuntimeError(self._lib.de_last_error().decode("utf-8", "replace"))
        self.n_ctx = n_ctx
        self.evaluated: list[int] = []  # tokens now in the context
        self.n_vocab = self._lib.de_n_vocab(self._handle)

    def close(self) -> None:
        if self._handle:
            self._lib.de_free(self._handle)
            self._handle = None

    def __enter__(self) -> "DoryEngine":
        return self

    def __exit__(self, *exc) -> None:
        self.close()

    def tokenize(self, text: str, *, parse_special: bool = True) -> list[int]:
        data = text.encode("utf-8")
        buf = (ctypes.c_int32 * (len(data) + 8))()
        n = self._lib.de_tokenize(self._handle, data, len(data), 0, int(parse_special), buf, len(buf))
        if n < 0:
            raise RuntimeError(self._lib.de_last_error().decode("utf-8", "replace"))
        return list(buf[:n])

    def reset(self) -> None:
        self._lib.de_reset(self._handle)
        self.evaluated = []

    def decode(self, tokens: list[int] | np.ndarray) -> np.ndarray:
        """Evaluate tokens and return a float32 copy of the last-token logits."""
        arr = np.ascontiguousarray(tokens, dtype=np.int32)
        if arr.ndim != 1 or len(arr) == 0:
            raise ValueError("decode needs a non-empty 1-D token list")
        ptr = self._lib.de_decode(self._handle, arr.ctypes.data_as(ctypes.POINTER(ctypes.c_int32)), len(arr))
        if not ptr:
            self.reset()  # a failed batch may have been partly evaluated
            raise RuntimeError(self._lib.de_last_error().decode("utf-8", "replace"))
        self.evaluated += arr.tolist()
        return np.ctypeslib.as_array(ptr, (self.n_vocab,)).copy()

    def piece(self, token: int) -> bytes:
        # 256 bytes covers any single token; a too-small buffer is reported as -1.
        buf = ctypes.create_string_buffer(256)
        n = self._lib.de_piece(self._handle, token, buf, len(buf))
        if n < 0:
            raise RuntimeError(self._lib.de_last_error().decode("utf-8", "replace"))
        return buf.raw[:n]

    def is_eog(self, token: int) -> bool:
        return bool(self._lib.de_is_eog(self._handle, token))

    def detokenize(self, tokens: list[int] | np.ndarray) -> str:
        return b"".join(self.piece(int(t)) for t in tokens).decode("utf-8", "replace")
