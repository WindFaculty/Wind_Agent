"""Builds the IFBench development set: 40 prompts of our own with IFEvalG constraints.

  python -I ifb_dev.py          (the venv with the IFBench dependencies)

Writes $FW_HOME/data/dev/ifb-dev.jsonl. The constraint types are not IFBench's: scores on this set
are for tuning only and are not IFBench scores.
"""
from __future__ import annotations

import json
import os
import random
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ifb  # noqa: E402

SEED = 20261222

# IFEvalG types left out because IFBench asks nearly the same thing (by meaning, not by name).
SAME_AS_IFBENCH = {
    "keywords:keyword_specific_position": "words:keywords_specific_position, sentence:keyword",
    "keywords:frequency": "count:keywords_multiple",
    "keywords:word_once": "count:keywords_multiple",
    "keywords:word_count_different_numbers": "count:keywords_multiple",
    "count:count_increment_word": "count:keywords_multiple",
    "count:count_unique": "words:repeats",
    "length_constraints:number_words": "count:word_count_range",
    "detectable_format:constrained_response": "format:options",
    "combination:repeat_prompt": "repeat:repeat_change",
    "copy:copy": "repeat:repeat_simple",
    "copy:copying_simple": "repeat:repeat_simple",
    "copy:copying_multiple": "repeat:repeat_simple",
    "new:copy_span_idx": "repeat:repeat_span",
    "keywords:start_end": "words:paragraph_last_first",
    "keywords:palindrome": "words:palindrome",
}
# Left out because another IFEvalG type here runs the same check.
DUPLICATES = {
    "letters:letter_counting2": "keywords:letter_frequency",
    "keywords:exclude_word_harder": "keywords:forbidden_words",
    "paragraphs:paragraphs": "length_constraints:number_paragraphs",
}

PROMPTS = [
    "Explain how a heat pump warms a house in winter.",
    "Write an email asking a landlord to repair a broken kitchen tap.",
    "Summarize the main reasons people keep a sleep diary.",
    "Plan a one-day walking visit to a small harbour town.",
    "Compare paper notebooks with note-taking apps for students.",
    "Write a product description for a folding bicycle light.",
    "Give advice to someone preparing for a first job interview.",
    "Describe what happens to bread dough while it rises.",
    "Draft a notice telling residents that the water will be off on Tuesday.",
    "Explain to a ten-year-old why the Moon changes shape.",
    "Suggest a weekly routine for looking after houseplants.",
    "Write a short story about a lighthouse keeper who finds a letter.",
    "Explain the difference between weather and climate.",
    "Write a thank-you message to a volunteer at a food bank.",
    "Propose ways a small office could use less paper.",
    "Describe how to patch a punctured bicycle tube.",
    "Write an announcement for a neighbourhood book swap.",
    "Compare cooking rice on a stove and in a rice cooker.",
    "Give a beginner's guide to reading a topographic map.",
    "Write a polite complaint about a delayed furniture delivery.",
    "Explain why some metals rust and others do not.",
    "Plan a study schedule for learning basic Spanish over one month.",
    "Describe a quiet morning at a vegetable market.",
    "Write instructions for backing up photos from a phone.",
    "Argue for or against keeping libraries open late.",
    "Explain how vaccines prepare the immune system.",
    "Write a toast for a colleague who is retiring.",
    "Recommend a way to organise a shared family calendar.",
    "Describe the life cycle of a frog.",
    "Write a cover letter opening for a junior gardener position.",
    "Explain what a budget is and how to start one.",
    "Suggest activities for a rainy afternoon with two children.",
    "Write a museum label for an old sewing machine.",
    "Compare trains and buses for a daily commute.",
    "Explain how to brew coffee with a pour-over filter.",
    "Write a message inviting friends to help paint a fence.",
    "Describe what a good night sky looks like far from a city.",
    "Outline the steps for adopting a dog from a shelter.",
    "Explain why stretching before exercise is debated.",
    "Write a brief safety guide for using a ladder at home.",
]

WORDS = ["garden", "window", "simple", "morning", "careful", "bright", "steady", "quiet"]


def kwargs_for(kind: str, rng: random.Random) -> dict:
    two = rng.sample(WORDS, 2)
    return {
        "keywords:existence": lambda: {"keywords": two},
        "keywords:forbidden_words": lambda: {"forbidden_words": rng.sample(["the", "very", "good", "also", "you"], 2)},
        "keywords:letter_frequency": lambda: {"letter": rng.choice("kvwy"), "let_frequency": rng.randint(4, 7),
                                              "let_relation": "at least"},
        "language:response_language": lambda: {"language": rng.choice(["es", "fr", "de"])},
        "length_constraints:number_sentences": lambda: {"num_sentences": rng.randint(4, 7), "relation": "less than"},
        "length_constraints:number_paragraphs": lambda: {"num_paragraphs": rng.randint(2, 4)},
        "length_constraints:nth_paragraph_first_word": lambda: {"num_paragraphs": 3, "nth_paragraph": rng.randint(2, 3),
                                                                "first_word": rng.choice(WORDS)},
        "detectable_content:number_placeholders": lambda: {"num_placeholders": rng.randint(2, 4)},
        "detectable_content:postscript": lambda: {"postscript_marker": rng.choice(["P.S.", "P.P.S"])},
        "detectable_format:number_bullet_lists": lambda: {"num_bullets": rng.randint(3, 5)},
        "detectable_format:number_highlighted_sections": lambda: {"num_highlights": rng.randint(2, 4)},
        "detectable_format:multiple_sections": lambda: {"section_spliter": rng.choice(["Section", "PART"]),
                                                        "num_sections": rng.randint(2, 4)},
        "startend:end_checker": lambda: {"end_phrase": rng.choice(["Is there anything else I can help with?",
                                                                   "That is all for today."])},
        "change_case:capital_word_frequency": lambda: {"capital_frequency": rng.randint(3, 6),
                                                       "capital_relation": "at least"},
        "copy:repeat_phrase": lambda: {"phrase": rng.choice(["the tea is warm", "we walk home slowly"]), "small_n": 3},
        "first_word:first_word_sent": lambda: {"first_word": rng.choice(["Then", "Now", "Also"])},
        "first_word:first_word_answer": lambda: {"first_word": rng.choice(["Certainly", "Honestly", "Today"])},
        "last_word:last_word_sent": lambda: {"last_word": rng.choice(["today", "indeed", "here"])},
        "last_word:last_word_answer": lambda: {"last_word": rng.choice(["goodbye", "tomorrow", "enough"])},
        "count:lowercase_counting": lambda: {"N": rng.randint(3, 4)},
        "letters:letter_counting": lambda: {"N": rng.choice([200, 300]), "relation": "less than"},
        "count:counting_composition": lambda: {"n_sent": 2, "n_words": rng.randint(5, 7)},
    }.get(kind, dict)()


# Types that fix the shape of the whole answer: each gets at most one simple companion.
SHAPES = {
    "detectable_format:json_format": {"keywords:existence", "keywords:forbidden_words"},
    "detectable_format:bigram_wrapping": {"keywords:forbidden_words", "punctuation:no_comma"},
    "detectable_format:square_brackets": {"punctuation:no_comma", "punctuation:punctuation_exclamation"},
    "detectable_format:sentence_hyphens": {"punctuation:no_comma", "punctuation:punctuation_exclamation"},
    "count:counting_composition": {"punctuation:no_comma", "punctuation:punctuation_exclamation"},
    "copy:repeat_phrase": {"punctuation:no_comma", "startend:quotation"},
}
# Pairs the registry's table does not list but that cannot (or can hardly) both hold.
EXCLUSIVE = [
    {"language:response_language", "change_case:english_capital", "change_case:english_lowercase"},
    {"language:response_language", "first_word:first_word_sent", "first_word:first_word_answer",
     "last_word:last_word_sent", "last_word:last_word_answer", "startend:end_checker",
     "length_constraints:nth_paragraph_first_word", "keywords:existence", "keywords:forbidden_words",
     "keywords:letter_frequency", "detectable_format:multiple_sections", "detectable_content:postscript"},
    {"length_constraints:number_paragraphs", "paragraphs:paragraphs2", "length_constraints:nth_paragraph_first_word",
     "combination:two_responses", "count:counting_composition"},
    {"startend:end_checker", "last_word:last_word_answer", "last_word:last_word_sent", "detectable_content:postscript",
     "startend:quotation"},
    {"first_word:first_word_sent", "first_word:first_word_answer", "startend:quotation",
     "detectable_format:title", "detectable_format:number_bullet_lists", "detectable_format:multiple_sections",
     "combination:two_responses", "length_constraints:nth_paragraph_first_word"},
    {"last_word:last_word_sent", "detectable_format:title", "detectable_format:number_bullet_lists",
     "detectable_format:multiple_sections", "detectable_content:number_placeholders"},
    {"punctuation:punctuation_dot", "first_word:first_word_sent", "last_word:last_word_sent",
     "length_constraints:number_sentences", "detectable_content:postscript"},
    {"change_case:english_lowercase", "change_case:capital_word_frequency", "first_word:first_word_answer",
     "first_word:first_word_sent", "detectable_content:postscript", "startend:end_checker"},
    {"change_case:english_capital", "count:lowercase_counting", "detectable_content:postscript"},
]


def kinds(registry) -> list[str]:
    left_out = set(SAME_AS_IFBENCH) | set(DUPLICATES)
    return sorted(k for k in registry.INSTRUCTION_DICT if k not in left_out)


def compatible(registry, chosen: list[str], kind: str) -> bool:
    if kind in chosen:
        return False
    for other in chosen:
        if other in SHAPES or kind in SHAPES:
            shape, rest = (other, kind) if other in SHAPES else (kind, other)
            if len(chosen) > 1 or rest not in SHAPES[shape]:
                return False
        elif any({kind, other} <= group for group in EXCLUSIVE):
            return False
        table = registry.INSTRUCTION_CONFLICTS
        # The shape list above overrides the registry, which is stricter for json_format.
        if kind not in SHAPES and other not in SHAPES and (other in table.get(kind, ()) or kind in table.get(other, ())):
            return False
    return True


def plan(registry, seed: int = SEED) -> list[list[str]]:
    """2 to 4 compatible types per prompt, every type used, the least used first."""
    rng = random.Random(seed)
    used = dict.fromkeys(kinds(registry), 0)
    rows = []
    for _ in PROMPTS:
        chosen: list[str] = []
        size = rng.choice([2, 3, 3, 4])
        for kind in sorted(used, key=lambda k: (used[k], rng.random())):
            if len(chosen) < size and compatible(registry, chosen, kind):
                chosen.append(kind)
        for kind in chosen:
            used[kind] += 1
        rows.append(chosen)
    return rows


def build(registry, seed: int = SEED) -> list[dict]:
    rng = random.Random(seed + 1)
    rows = []
    for number, (prompt, chosen) in enumerate(zip(PROMPTS, plan(registry, seed))):
        sentences, kwargs = [prompt], []
        for kind in chosen:
            args = kwargs_for(kind, rng)
            sentences.append(registry.INSTRUCTION_DICT[kind](kind).build_description(**args).strip())
            kwargs.append(args)
        rows.append({"key": f"dev{number}", "prompt": " ".join(sentences), "instruction_id_list": chosen,
                     "kwargs": kwargs, "grader": "ifevalg"})
    return rows


def overlap(rows: list[dict], test: list[dict]) -> float:
    """Highest word-trigram Jaccard between one of our prompts and one of the test prompts."""
    def grams(text: str) -> set[tuple[str, ...]]:
        words = text.lower().split()
        return {tuple(words[i:i + 3]) for i in range(len(words) - 2)}
    ours, theirs = [grams(p) for p in PROMPTS[:len(rows)]], [grams(r["prompt"]) for r in test]
    return max((len(a & b) / len(a | b) for a in ours for b in theirs if a | b), default=0.0)


def main() -> int:
    home = Path(os.environ.get("FW_HOME", "D:/data/fast-worker"))
    rows = build(ifb.ifevalg(home / "data" / "dev" / "src" / "IFEvalG"))
    test = list(ifb.load(home / "ifbench-src").values())
    target = home / "data" / "dev" / "ifb-dev.jsonl"
    target.parent.mkdir(parents=True, exist_ok=True)
    tmp = target.with_suffix(".tmp")
    with open(tmp, "w", encoding="utf-8", newline="\n") as f:
        f.writelines(json.dumps(r, ensure_ascii=False) + "\n" for r in rows)
    os.replace(tmp, target)
    used = sorted({k for r in rows for k in r["instruction_id_list"]})
    same = {r["prompt"] for r in rows} & {r["prompt"] for r in test}
    print(f"{len(rows)} prompts, {len(used)} types -> {target}")
    print(f"identical to a test prompt: {len(same)}; highest trigram Jaccard: {overlap(rows, test):.3f}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
