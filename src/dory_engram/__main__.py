"""CLI: Dory2.0 4B on llama.cpp with Engramer fact memory."""

from __future__ import annotations

import argparse
import codecs
import json
import os
import sys
from pathlib import Path

import numpy as np

from .engine import DoryEngine
from .generation import generate
from .memory import FactMemory, build_fact_memory, chat_prompt, parse_facts

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_BIN = ROOT / "bin"
DEFAULT_FACTS = ROOT / "facts" / "demo.txt"


def default_model() -> Path:
    """DORY2_MODEL, else the model chosen in the desktop app, else the first .gguf in models/."""
    if chosen := os.environ.get("DORY2_MODEL"):
        return Path(chosen)
    try:
        settings = Path(os.environ["LOCALAPPDATA"]) / "dory-engram" / "settings.json"
        return Path(json.loads(settings.read_text(encoding="utf-8"))["model"])
    except (OSError, ValueError, KeyError):
        return next(iter(sorted((ROOT / "models").glob("*.gguf"))), ROOT / "models" / "model.gguf")


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="dory_engram",
        description="Dory2.0 4B (llama.cpp CUDA) with an Engramer sparse fact memory.",
    )
    parser.add_argument("question", nargs="*", help="question; omit for an interactive loop")
    parser.add_argument("--model", type=Path, default=default_model(), help="Dory2.0 GGUF")
    parser.add_argument("--bin-dir", type=Path, default=DEFAULT_BIN, help="directory with dory_engine.dll")
    parser.add_argument("--facts", type=Path, default=DEFAULT_FACTS, help="question ||| answer file")
    parser.add_argument("--no-memory", action="store_true", help="disable Engramer (baseline model)")
    parser.add_argument("--loops", type=int, default=2, choices=(1, 2, 3, 4), help="Dory2 recurrent loops")
    parser.add_argument("--ctx", type=int, default=4096, dest="n_ctx", help="context size in tokens")
    parser.add_argument("--max-new-tokens", type=int, default=2048)
    parser.add_argument("--temp", type=float, default=1.0)
    parser.add_argument("--top-p", type=float, default=0.95)
    # shortcut: weights cap at ~log(vocab) (~14.7), so 1.0 can lose to a >14 logit gap; 2.0 covers observed gaps.
    parser.add_argument("--strength", type=float, default=2.0, help="Engramer logit correction scale")
    parser.add_argument("--think", action="store_true", help="enable reasoning for non-memory questions")
    return parser


def load_memory(engine: DoryEngine, path: Path) -> FactMemory:
    if not path.is_file():
        raise SystemExit(f"facts file not found: {path}")
    facts = parse_facts(path.read_text(encoding="utf-8"))
    eos_ids = engine.tokenize("<|im_end|>")
    if len(eos_ids) != 1:
        raise RuntimeError(f"<|im_end|> should tokenize to one id, got {eos_ids}")
    # Memory answers always use the non-thinking prompt; --think only affects normal chat.
    return build_fact_memory(
        facts, engine.tokenize, n_vocab=engine.n_vocab, eos_id=eos_ids[0], thinking=False
    )


def answer(engine: DoryEngine, memory: FactMemory | None, question: str, args, rng) -> None:
    entry = memory.route(question) if memory is not None else None
    if entry is not None:
        prompt_ids = list(entry.prompt_ids)
        print(f"[memory] {entry.fact.question}", file=sys.stderr)
    else:
        prompt_ids = engine.tokenize(chat_prompt(question, thinking=args.think))

    decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")

    def emit(token: int) -> None:
        sys.stdout.write(decoder.decode(engine.piece(token)))
        sys.stdout.flush()

    generate(
        engine,
        prompt_ids,
        max_new_tokens=args.max_new_tokens,
        temperature=args.temp,
        top_p=args.top_p,
        rng=rng,
        entry=entry,
        strength=args.strength,
        emit=emit,
    )
    sys.stdout.write(decoder.decode(b"", final=True) + "\n")
    sys.stdout.flush()


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    if args.n_ctx < 256:
        raise SystemExit("--ctx must be at least 256")
    if not 0 < args.top_p <= 1:
        raise SystemExit("--top-p must be in (0, 1]")
    with DoryEngine(
        args.model, bin_dir=args.bin_dir, n_ctx=args.n_ctx, loops=args.loops
    ) as engine:
        memory = None
        if not args.no_memory:
            memory = load_memory(engine, args.facts)
            print(
                f"[memory] {len(memory.entries)} facts from {args.facts} "
                f"({memory.adapter.num_contexts} contexts, {memory.adapter.nnz} weights)",
                file=sys.stderr,
            )
        rng = np.random.default_rng()
        if args.question:
            answer(engine, memory, " ".join(args.question), args, rng)
            return 0
        while True:
            try:
                question = input("you> ").strip()
            except (EOFError, KeyboardInterrupt):
                print()
                return 0
            if not question:
                continue
            if question in {"exit", "quit", ":q"}:
                return 0
            answer(engine, memory, question, args, rng)


if __name__ == "__main__":
    raise SystemExit(main())
