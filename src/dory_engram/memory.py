"""Engramer fact memory bound to Dory2.0 chat prompts."""

from __future__ import annotations

import unicodedata
from collections.abc import Callable, Sequence
from dataclasses import dataclass

from engramer import EngramAdapter

# Dory2.0 chat template markers (tokenizer special tokens).
THINK_OPEN = "<" "think" ">"
THINK_CLOSE = "</think>"


def chat_prompt(question: str, *, thinking: bool) -> str:
    prefix = (
        "<|im_start|>system\n<|im_end|>\n"
        f"<|im_start|>user\n{question}<|im_end|>\n"
        "<|im_start|>assistant\n"
    )
    return prefix + (THINK_OPEN + "\n" if thinking else THINK_OPEN + THINK_CLOSE)


def normalize_question(text: str) -> str:
    """Case/width/whitespace/trailing-punctuation insensitive question key."""
    folded = unicodedata.normalize("NFKC", text).casefold()
    return " ".join(folded.split()).rstrip("?.!。？！")


@dataclass(frozen=True)
class Fact:
    question: str
    answer: str


def parse_facts(text: str) -> list[Fact]:
    """One `question ||| answer` per line; blank lines and `#` comments ignored."""
    facts: list[Fact] = []
    seen: dict[str, int] = {}
    for lineno, raw in enumerate(text.splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        if "|||" not in line:
            raise ValueError(f"facts line {lineno}: expected 'question ||| answer'")
        question, answer = (part.strip() for part in line.split("|||", 1))
        if not question or not answer:
            raise ValueError(f"facts line {lineno}: empty question or answer")
        key = normalize_question(question)
        if key in seen:
            raise ValueError(f"facts line {lineno}: duplicate question (first on line {seen[key]})")
        seen[key] = lineno
        facts.append(Fact(question, answer))
    if not facts:
        raise ValueError("no facts found")
    return facts


@dataclass(frozen=True)
class MemoryEntry:
    fact: Fact
    prompt_ids: tuple[int, ...]
    path: tuple[int, ...]
    weights: tuple[float, ...]


@dataclass(frozen=True)
class FactMemory:
    adapter: EngramAdapter
    entries: dict[str, MemoryEntry]

    def route(self, question: str) -> MemoryEntry | None:
        # shortcut: exact normalized-question routing; add Engramer SemanticIndex
        # (MiniLM + torch) when paraphrased questions must hit memory too.
        return self.entries.get(normalize_question(question))


def build_fact_memory(
    facts: Sequence[Fact],
    tokenize: Callable[[str], list[int]],
    *,
    n_vocab: int,
    eos_id: int,
    thinking: bool = False,
    l1: float = 0.05,
) -> FactMemory:
    """Fit Engramer on `chat prompt + answer + eos` docs and snapshot each answer path.

    The chat prompt's last tokens are identical for every fact, so a bare suffix
    processor would collide. The path snapshot is the chat-safe continuation
    form: corrections apply only while the generated tokens equal the stored
    answer prefix, and only when that fact's canonical prompt is fed.
    """
    if not facts:
        raise ValueError("no facts to learn")
    prompts: list[tuple[int, ...]] = []
    paths: list[tuple[int, ...]] = []
    docs: list[tuple[int, ...]] = []
    for fact in facts:
        prompt_ids = tuple(tokenize(chat_prompt(fact.question, thinking=thinking)))
        answer_ids = tuple(tokenize(fact.answer)) + (eos_id,)
        if not prompt_ids:
            raise ValueError(f"empty prompt for: {fact.question!r}")
        prompts.append(prompt_ids)
        paths.append(answer_ids)
        docs.append(prompt_ids + answer_ids)
    adapter = EngramAdapter.fit(docs, vocab_size=n_vocab, l1=l1)

    entries: dict[str, MemoryEntry] = {}
    for fact, prompt_ids, answer_ids in zip(facts, prompts, paths, strict=True):
        context = list(prompt_ids)
        path: list[int] = []
        weights: list[float] = []
        for token in answer_ids:
            weight = adapter.lookup(context).get(token, 0.0)
            if weight <= 0:
                break
            path.append(token)
            weights.append(weight)
            context.append(token)
        if not weights:
            raise ValueError(f"memory could not learn the answer to: {fact.question!r}")
        entries[normalize_question(fact.question)] = MemoryEntry(
            fact=fact,
            prompt_ids=prompt_ids,
            path=tuple(path),
            weights=tuple(weights),
        )
    return FactMemory(adapter=adapter, entries=entries)


def correction(
    entry: MemoryEntry, generated: Sequence[int], strength: float
) -> tuple[int, float] | None:
    """Next (token, logit delta) while the generated prefix follows the stored path."""
    step = len(generated)
    if strength == 0 or step >= len(entry.path) or tuple(generated) != entry.path[:step]:
        return None
    return entry.path[step], entry.weights[step] * strength
