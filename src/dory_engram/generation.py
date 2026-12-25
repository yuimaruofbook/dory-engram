"""Sampling loop that owns token selection so Engramer can steer logits."""

from __future__ import annotations

from collections.abc import Callable, Sequence

import numpy as np

from .memory import MemoryEntry, correction


def sample_token(
    logits: np.ndarray, *, temperature: float, top_p: float, rng: np.random.Generator
) -> int:
    if temperature <= 0:
        return int(np.argmax(logits))
    scaled = logits.astype(np.float64) / temperature
    scaled -= scaled.max()
    probs = np.exp(scaled)
    probs /= probs.sum()
    if top_p < 1.0:
        # Sorting the whole 131k vocabulary costs ~14 ms per token; the nucleus is nearly always in the top 1000.
        top = np.argpartition(-probs, 1000)[:1000] if len(probs) > 1000 else np.arange(len(probs))
        if probs[top].sum() < top_p:
            top = np.arange(len(probs))
        order = top[np.argsort(-probs[top])]
        sorted_p = probs[order]
        kept = sorted_p[(np.cumsum(sorted_p) - sorted_p) < top_p]
        return int(order[rng.choice(len(kept), p=kept / kept.sum())])
    return int(rng.choice(len(probs), p=probs))


def generate(
    engine,
    prompt_ids: Sequence[int],
    *,
    max_new_tokens: int,
    temperature: float,
    top_p: float,
    rng: np.random.Generator,
    entry: MemoryEntry | None = None,
    strength: float = 2.0,
    emit: Callable[[int], None] | None = None,
) -> list[int]:
    """Generate from the prompt, reusing the context if the prompt extends it. A routed fact replays greedily with its corrections."""
    if not prompt_ids:
        raise ValueError("empty prompt")
    if len(prompt_ids) >= engine.n_ctx:
        raise ValueError(f"prompt of {len(prompt_ids)} tokens does not fit n_ctx={engine.n_ctx}")
    done = len(engine.evaluated)
    if done >= len(prompt_ids) or list(prompt_ids[:done]) != engine.evaluated:
        engine.reset()
        done = 0
    logits = engine.decode(prompt_ids[done:])
    greedy = entry is not None or temperature <= 0
    generated: list[int] = []
    for _ in range(max_new_tokens):
        scores = logits
        if entry is not None:
            fix = correction(entry, generated, strength)
            if fix is not None:
                token, delta = fix
                scores = logits.copy()
                scores[token] += delta
        if greedy:
            next_id = int(np.argmax(scores))
        else:
            next_id = sample_token(scores, temperature=temperature, top_p=top_p, rng=rng)
        generated.append(next_id)
        if engine.is_eog(next_id):
            break
        if emit is not None:
            emit(next_id)
        if len(prompt_ids) + len(generated) >= engine.n_ctx or len(generated) >= max_new_tokens:
            break
        logits = engine.decode([next_id])
    return generated
