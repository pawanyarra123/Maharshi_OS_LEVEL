import re
from dataclasses import dataclass, field
from typing import Dict, List, Optional

from salaar import ChoiceItem


@dataclass
class ParsedQuestion:
    raw_text: str
    cleaned_question: str
    question_type: str  # mcq | mathematical | numerical | programming | logical | general | ambiguous
    choices: List[ChoiceItem] = field(default_factory=list)
    needs_clarification: bool = False
    clarification_prompt: Optional[str] = None
    ocr_quality_score: float = 1.0


_CHOICE_PATTERN = re.compile(r"^\s*(?:[-•*—]\s*)?(?:[\(\[]?([A-Da-d1-4])[\)\].:\-])\s+(.+)$")

_CODE_HINTS = (
    "def ", "class ", "return ", "for (", "for i ", "while (", "while ", "int ", "public ",
    "console.log", "printf", "print(", "=>", "{", "}", "import ", "select ", "fn ", "let mut ",
)

_MATH_HINTS = (
    "=", "+", "-", "*", "/", "^", "√", "∫", "∑", "dx", "dy", "sin(", "cos(",
    "log(", "matrix", "derivative", "integral", "equation", "solve for", "calculate",
)


def clean_ocr_text(raw: str) -> str:
    if not raw:
        return ""
    lines = [re.sub(r"[ \t]+", " ", line).strip() for line in raw.replace("\r\n", "\n").split("\n")]
    return "\n".join(line for line in lines if line)


def detect_question_type(text: str, choices: List[ChoiceItem]) -> str:
    lower = text.lower()
    if choices:
        return "mcq"
    if any(hint in lower for hint in _CODE_HINTS):
        return "programming"
    if any(hint in lower for hint in _MATH_HINTS) or re.search(r"\b\d+\s*[\+\-\*/\^=]\s*\d+", text):
        if re.search(r"\b(what is|evaluate|compute|calculate|find the value)\b", lower):
            return "numerical"
        return "mathematical"
    if re.search(r"\b(if all|therefore|conclude|syllogism|true or false|logical)\b", lower):
        return "logical"
    return "general"


def parse_question_structure(
    raw_text: str,
    provided_options: Optional[Dict[str, str]] = None,
    ocr_confidence: float = 1.0,
) -> ParsedQuestion:
    cleaned = clean_ocr_text(raw_text)
    if ocr_confidence < 0.35 or not cleaned or len(cleaned) < 6:
        return ParsedQuestion(
            raw_text=raw_text,
            cleaned_question=cleaned,
            question_type="ambiguous",
            choices=[],
            needs_clarification=True,
            clarification_prompt=(
                "OCR confidence is too low or the extracted question is incomplete. "
                "Ensure the full question text is clearly visible and try again."
            ),
            ocr_quality_score=ocr_confidence,
        )

    choices: List[ChoiceItem] = []
    if provided_options:
        for label in ("A", "B", "C", "D"):
            val = (provided_options.get(label) or provided_options.get(label.lower()) or "").strip()
            if val:
                choices.append(ChoiceItem(label=label, text=val))

    question_lines: List[str] = []
    for line in cleaned.split("\n"):
        m = _CHOICE_PATTERN.match(line)
        if m:
            raw_lbl = m.group(1).upper()
            lbl = {"1": "A", "2": "B", "3": "C", "4": "D"}.get(raw_lbl, raw_lbl)
            txt = m.group(2).strip()
            if not any(c.label == lbl for c in choices):
                choices.append(ChoiceItem(label=lbl, text=txt))
        else:
            question_lines.append(line)

    q_text = "\n".join(question_lines).strip() or cleaned
    q_type = detect_question_type(q_text, choices)

    return ParsedQuestion(
        raw_text=raw_text,
        cleaned_question=q_text,
        question_type=q_type,
        choices=choices,
        needs_clarification=False,
        clarification_prompt=None,
        ocr_quality_score=ocr_confidence,
    )
