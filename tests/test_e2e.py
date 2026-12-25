"""Real-model check: Engramer memory must make Dory2 answer a fictional fact.

Opt-in because it needs the GGUF, built DLLs and a CUDA GPU:
    $env:DORY2_E2E = "1"; python -m pytest tests/test_e2e.py -q
"""

from __future__ import annotations

import os
from pathlib import Path

import numpy as np
import pytest

from dory_engram.__main__ import default_model
from dory_engram import DoryEngine, build_fact_memory, chat_prompt, generate, parse_facts

ROOT = Path(__file__).resolve().parents[1]
MODEL = default_model()

pytestmark = pytest.mark.skipif(
    os.environ.get("DORY2_E2E") != "1" or not MODEL.is_file(),
    reason="set DORY2_E2E=1 and provide the Dory2 GGUF + built DLLs",
)

FACTS = (
    "What is the vault code for the Sapporo annex? ||| "
    "The vault code for the Sapporo annex is 73-Kestrel-9.\n"
    "札幌ラボのWi-Fi名は？ ||| 札幌ラボのWi-Fi名は Kestrel-7 です。\n"
)


def test_memory_makes_the_model_answer_a_fictional_fact():
    facts = parse_facts(FACTS)
    question = facts[0].question
    with DoryEngine(MODEL, bin_dir=ROOT / "bin", n_ctx=1024, loops=2) as engine:
        eos = engine.tokenize("<|im_end|>")
        assert len(eos) == 1
        memory = build_fact_memory(facts, engine.tokenize, n_vocab=engine.n_vocab, eos_id=eos[0])
        entry = memory.route(question)
        assert entry is not None and entry.weights and all(w > 0 for w in entry.weights)

        baseline = generate(
            engine,
            engine.tokenize(chat_prompt(question, thinking=False)),
            max_new_tokens=48,
            temperature=0.0,
            top_p=0.95,
            rng=np.random.default_rng(0),
        )
        with_memory = generate(
            engine,
            list(entry.prompt_ids),
            max_new_tokens=48,
            temperature=0.0,
            top_p=0.95,
            rng=np.random.default_rng(0),
            entry=entry,
        )
        baseline_text = engine.detokenize(baseline)
        memory_text = engine.detokenize(with_memory)
        print("\nbaseline:", baseline_text)
        print("memory:  ", memory_text)
        assert baseline_text.lower().strip() != entry.fact.answer.lower().strip()
        assert memory_text.strip() == entry.fact.answer
        assert list(with_memory) == list(entry.path)

        # Japanese fact: a large base-logit gap needs the default strength=2.0.
        jp_entry = memory.route(facts[1].question)
        assert jp_entry is not None
        jp_generated = generate(
            engine,
            list(jp_entry.prompt_ids),
            max_new_tokens=48,
            temperature=0.0,
            top_p=0.95,
            rng=np.random.default_rng(0),
            entry=jp_entry,
        )
        assert engine.detokenize(jp_generated).strip() == jp_entry.fact.answer
        assert list(jp_generated) == list(jp_entry.path)
