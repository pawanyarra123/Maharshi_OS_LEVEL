import json
from typing import Any, Dict, Optional

import httpx
from openai import APIConnectionError, APIStatusError, APITimeoutError, AsyncOpenAI, AuthenticationError, RateLimitError

from salaar import logger, settings


class OpenAIProviderError(RuntimeError):
    """Sanitized OpenAI provider error safe to surface to logs/client without leaking secrets."""

    def __init__(self, message: str, status_code: Optional[int] = None) -> None:
        super().__init__(message)
        self.status_code = status_code


SYSTEM_INSTRUCTIONS = (
    "You are MAHARSHI, an accurate educational and technical learning assistant. "
    "You receive raw text extracted by local Windows OCR from the user's screen. "
    "The text may contain UI/sidebar noise or multiple-choice options in any layout. "
    "First, identify the primary question being asked and ignore unrelated UI/terminal noise. "
    "Second, extract all answer options (A, B, C, D) if present in the text. "
    "Third, note that local OCR may occasionally misread ']' as '1' or ',' as '.' in vectors/matrices (e.g. '[8.91' for '[8, 9]'); interpret the clear mathematical intent without inventing missing problems. "
    "Fourth, verify every mathematical calculation, logical step, and code trace carefully before choosing an answer. "
    "You never invent missing text if the OCR input is incomplete or ambiguous. "
    "Respond strictly as a JSON object with keys: "
    "question_type (mcq|mathematical|numerical|programming|logical|general|ambiguous), "
    "extracted_question (string), "
    "options (object mapping 'A','B','C','D' to option text strings, or {} if not an MCQ), "
    "answer (string), "
    "directional_choice ('A'|'B'|'C'|'D'|null), "
    "explanation (string), "
    "confidence (float 0..1), "
    "needs_clarification (bool), "
    "clarification_prompt (string|null), "
    "formula (string|null), "
    "calculation_steps (string|null), "
    "code_snippet (string|null), "
    "expected_output (string|null)."
)


def get_active_model() -> str:
    """Reads OPENAI_MODEL or OPENROUTER_MODEL dynamically so model switching requires no client rebuild."""
    import os
    env_model = os.getenv("OPENAI_MODEL", "").strip() or os.getenv("OPENROUTER_MODEL", "").strip()
    return env_model or settings.openai_model


def check_ai_provider_health() -> Dict[str, Any]:
    key = settings.openai_api_key
    configured = bool(key)
    valid_format = configured and len(key) >= 12
    return {
        "provider": "openai",
        "configured": configured,
        "credentials_valid_format": valid_format,
        "base_url": settings.openai_base_url,
        "active_model": get_active_model(),
    }


def _extract_json_object(raw_text: str) -> Dict[str, Any]:
    text = (raw_text or "").strip()
    if text.startswith("```"):
        lines = text.splitlines()
        if len(lines) >= 3:
            text = "\n".join(lines[1:-1]).strip()
            if text.startswith("json"):
                text = text[4:].strip()
    try:
        parsed = json.loads(text)
        if isinstance(parsed, dict):
            return parsed
    except json.JSONDecodeError:
        pass

    start = text.find("{")
    end = text.rfind("}")
    if start != -1 and end > start:
        try:
            parsed = json.loads(text[start : end + 1])
            if isinstance(parsed, dict):
                return parsed
        except json.JSONDecodeError:
            pass

    return {
        "question_type": "general",
        "extracted_question": "",
        "answer": text,
        "directional_choice": None,
        "explanation": text,
        "confidence": 0.7,
        "needs_clarification": False,
        "clarification_prompt": None,
    }


async def call_openai_reasoning(
    prompt: str,
    model_override: Optional[str] = None,
    timeout_seconds: Optional[float] = None,
    image_base64: Optional[str] = None,
) -> Dict[str, Any]:
    """
    Calls the hosted OpenAI-compatible API (OpenRouter/OpenAI) using AsyncOpenAI.
    Supports multimodal image_base64 (like pawan_project) as well as text-only.
    """
    if not settings.openai_api_key:
        raise OpenAIProviderError("OPENAI_API_KEY is not configured on the cloud backend.", 503)

    model_id = (model_override or get_active_model()).strip()
    timeout = timeout_seconds or settings.request_timeout_seconds

    if image_base64:
        clean_b64 = image_base64.strip()
        mime = "image/jpeg" if clean_b64.startswith("/9j/") else "image/png"
        user_content: Any = [
            {"type": "text", "text": prompt},
            {
                "type": "image_url",
                "image_url": {"url": f"data:{mime};base64,{clean_b64}"},
            },
        ]
    else:
        user_content = prompt

    for attempt in range(2):
        try:
            async with httpx.AsyncClient(timeout=timeout) as http_client:
                client = AsyncOpenAI(
                    api_key=settings.openai_api_key,
                    base_url=settings.openai_base_url,
                    timeout=timeout,
                    http_client=http_client,
                )
                response = await client.chat.completions.create(
                    model=model_id,
                    temperature=0.0,
                    response_format={"type": "json_object"},
                    messages=[
                        {"role": "system", "content": SYSTEM_INSTRUCTIONS},
                        {"role": "user", "content": user_content},
                    ],
                )
            content = response.choices[0].message.content or ""
            parsed = _extract_json_object(content)
            parsed["_model_used"] = model_id
            return parsed
        except AuthenticationError as exc:
            logger.warning("OpenAI authentication failed (401)")
            raise OpenAIProviderError("OpenAI authentication failed (HTTP 401): invalid OPENAI_API_KEY.", 401) from exc
        except RateLimitError as exc:
            logger.warning("OpenAI rate limit exceeded (429)")
            raise OpenAIProviderError("OpenAI rate limit exceeded (HTTP 429). Please retry shortly.", 429) from exc
        except APITimeoutError as exc:
            logger.warning("OpenAI request timed out")
            raise OpenAIProviderError("OpenAI request timed out.", 504) from exc
        except APIConnectionError as exc:
            logger.warning("OpenAI connection error (attempt %d): %s", attempt + 1, exc)
            if attempt == 0:
                import asyncio
                await asyncio.sleep(0.3)
                continue
            raise OpenAIProviderError(f"Unable to reach OpenAI API ({type(exc).__name__}).", 502) from exc
        except APIStatusError as exc:
            logger.warning("OpenAI API status error: %s", exc.status_code)
            raise OpenAIProviderError(f"OpenAI API returned HTTP {exc.status_code}.", exc.status_code) from exc
