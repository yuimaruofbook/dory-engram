"""Dory2.0 4B (llama.cpp) + Engramer sparse fact memory."""

from .engine import DoryEngine
from .generation import generate, sample_token
from .memory import (
    Fact,
    FactMemory,
    MemoryEntry,
    build_fact_memory,
    chat_prompt,
    correction,
    normalize_question,
    parse_facts,
)
