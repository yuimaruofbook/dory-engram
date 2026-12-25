"""Offline tests for fact parsing, Engramer path snapshots and sampling."""

from __future__ import annotations

import numpy as np
import pytest

from dory_engram.generation import sample_token
from dory_engram.memory import (
    THINK_CLOSE,
    THINK_OPEN,
    build_fact_memory,
    chat_prompt,
    correction,
    normalize_question,
    parse_facts,
)


class FakeTokenizer:
    """Whitespace tokenizer with ids assigned on first use."""

    def __init__(self) -> None:
        self.ids: dict[str, int] = {}

    def __call__(self, text: str) -> list[int]:
        return [self.ids.setdefault(word, len(self.ids)) for word in text.split()]


def test_normalize_question_ignores_case_width_spacing_and_trailing_punctuation():
    assert normalize_question("  What  is the badge for office 042? ") == "what is the badge for office 042"
    assert normalize_question("ＷＨＡＴ is it。") == "what is it"


def test_parse_facts_skips_comments_and_rejects_bad_lines():
    facts = parse_facts("# note\n\nWhat is X? ||| X is one.\nY? ||| Y is two.\n")
    assert [(f.question, f.answer) for f in facts] == [
        ("What is X?", "X is one."),
        ("Y?", "Y is two."),
    ]
    for bad in ("no separator\n", "\n# only comment\n", "q |||   \n", "q? ||| a\nQ ||| b\n"):
        with pytest.raises(ValueError):
            parse_facts(bad)


def test_chat_prompt_matches_dory2_template():
    assert chat_prompt("Hi", thinking=False) == (
        "<|im_start|>system\n<|im_end|>\n"
        "<|im_start|>user\nHi<|im_end|>\n"
        "<|im_start|>assistant\n" + THINK_OPEN + THINK_CLOSE
    )
    assert chat_prompt("Hi", thinking=True) == (
        "<|im_start|>system\n<|im_end|>\n"
        "<|im_start|>user\nHi<|im_end|>\n"
        "<|im_start|>assistant\n" + THINK_OPEN + "\n"
    )


def test_memory_snapshots_answer_paths_and_only_fires_on_that_path():
    tok = FakeTokenizer()
    facts = parse_facts(
        "What color is badge 042? ||| It is pale green.\n"
        "What color is badge 117? ||| It is amber.\n"
    )
    eos = tok("<|im_end|>")[0]
    memory = build_fact_memory(facts, tok, n_vocab=256, eos_id=eos)

    entry = memory.route("  WHAT color is badge 042 ")
    assert entry is not None and entry.fact.answer == "It is pale green."
    expected = tok("It is pale green.") + [eos]
    assert list(entry.path) == expected
    assert all(w > 0 for w in entry.weights)
    assert memory.route("How much is the rent for office 042?") is None

    assert correction(entry, [], 1.0) == (entry.path[0], entry.weights[0])
    assert correction(entry, [entry.path[0]], 2.0) == (entry.path[1], entry.weights[1] * 2.0)
    assert correction(entry, [eos], 1.0) is None  # diverged from the stored answer
    assert correction(entry, list(entry.path), 1.0) is None  # path exhausted
    assert correction(entry, [], 0.0) is None  # strength 0 disables corrections


def test_answers_reach_eos_even_when_prefixes_collide():
    tok = FakeTokenizer()
    facts = parse_facts("Q one? ||| Same answer.\nQ two? ||| Same answer.\n")
    eos = tok("<|im_end|>")[0]
    memory = build_fact_memory(facts, tok, n_vocab=256, eos_id=eos)
    for fact in facts:
        entry = memory.route(fact.question)
        assert entry is not None and list(entry.path)[-1] == eos


def test_sample_token_greedy_and_top_p():
    logits = np.array([-1e9, 2.0, 1.0, 0.0], dtype=np.float32)
    rng = np.random.default_rng(0)
    assert sample_token(logits, temperature=0, top_p=1.0, rng=rng) == 1
    for _ in range(20):
        assert sample_token(logits, temperature=1.0, top_p=0.5, rng=rng) == 1
        assert sample_token(logits, temperature=1.0, top_p=1.0, rng=rng) in (1, 2, 3)


def test_top_p_on_a_large_vocab_matches_the_full_sort():
    for scale in (0.1, 8.0):  # flat: nucleus exceeds the top 1000; peaked: inside it
        logits = np.random.default_rng(1).normal(size=5000).astype(np.float32) * scale
        probs = np.exp(logits.astype(np.float64) - logits.max())
        probs /= probs.sum()
        order = np.argsort(-probs)
        nucleus = set(order[: np.searchsorted(np.cumsum(probs[order]), 0.9) + 1].tolist())
        rng = np.random.default_rng(2)
        drawn = {sample_token(logits, temperature=1.0, top_p=0.9, rng=rng) for _ in range(3000)}
        assert drawn <= nucleus
        assert len(nucleus) > 1000 or len(drawn) > len(nucleus) / 4
