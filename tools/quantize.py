"""Quantize the Dory2.0 GGUF to Q8_0 with the bundled llama.dll (no extra tools needed).

Usage: python tools/quantize.py SRC.gguf DST.gguf
"""

import ctypes as C
import os
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src"))
from dory_engram.__main__ import DEFAULT_BIN
from dory_engram.engine import _load_library

Q8_0 = 7  # LLAMA_FTYPE_MOSTLY_Q8_0


class Params(C.Structure):
    """llama_model_quantize_params of the pinned fork commit (include/llama.h)."""

    _fields_ = [
        ("nthread", C.c_int32),
        ("ftype", C.c_int),
        ("output_tensor_type", C.c_int),
        ("token_embedding_type", C.c_int),
        *[(n, C.c_bool) for n in ("allow_requantize", "quantize_output_tensor", "only_copy", "pure", "keep_split", "dry_run")],
        *[(n, C.c_void_p) for n in ("imatrix", "kv_overrides", "tt_overrides", "prune_layers")],
        ("max_buf_size", C.c_size_t),
        *[(n, C.c_void_p) for n in ("activations", "statistics", "stats_schema")],
        ("target_bpw", C.c_float),
        ("target_size", C.c_int64),
        *[(n, C.c_void_p) for n in ("state_file", "target_exclude", "abort_callback", "abort_callback_data")],
    ]


def main() -> int:
    src, dst = map(Path, sys.argv[1:3])
    if dst.exists():
        raise SystemExit(f"already exists: {dst}")
    _load_library(DEFAULT_BIN)
    llama = C.CDLL(str(DEFAULT_BIN / "llama.dll"))
    llama.llama_model_quantize_default_params.restype = Params
    llama.llama_model_quantize.argtypes = [C.c_char_p, C.c_char_p, C.POINTER(Params)]
    llama.llama_model_quantize.restype = C.c_uint32
    params = llama.llama_model_quantize_default_params()
    params.ftype = Q8_0
    params.nthread = max(1, (os.cpu_count() or 4) // 2)
    part = dst.with_name(dst.name + ".part")
    if llama.llama_model_quantize(os.fsencode(src), os.fsencode(part), C.byref(params)) != 0:
        raise SystemExit("quantization failed (see log above)")
    part.rename(dst)
    print(f"{dst} {dst.stat().st_size / 1e9:.2f} GB")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
