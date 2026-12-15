import asyncio
import time
from typing import List

from fastapi import HTTPException

from arjun import OpenAIProviderError, call_openai_reasoning, get_active_model
from kalki import parse_question_structure
from salaar import (
    AnalyzeQuestionResponse,
    ChoiceItem,
    QuestionAnalyzeRequest,
    is_request_cancelled,
    register_active_task,
    unregister_active_task,
)
from yash import save_analysis_log


def _resolve_directional_choice(ai_result: dict, choices: List[ChoiceItem]) -> str | None:
    raw_dir = str(ai_result.get("directional_choice") or "").strip().upper()
    if raw_dir and raw_dir[0] in {"A", "B", "C", "D"}:
        return raw_dir[0]

    ans = str(ai_result.get("answer") or "").strip()
    if ans and ans[0].upper() in {"A", "B", "C", "D"} and (len(ans) == 1 or ans[1] in ").:- "):
        return ans[0].upper()

    for c in choices:
        if c.text and ans and c.text.strip().lower() == ans.lower() and c.label.upper() in {"A", "B", "C", "D"}:
            return c.label.upper()
    return None


def _build_reasoning_prompt(question_text: str, choices: List[ChoiceItem], q_type: str, ocr_confidence: float) -> str:
    choices_str = "\n".join(f"{c.label}. {c.text}" for c in choices) if choices else "None"
    return (
        f"Question Type: {q_type}\n"
        f"OCR Confidence: {ocr_confidence:.2f}\n"
        f"Extracted Question:\n{question_text}\n\n"
        f"Options:\n{choices_str}\n\n"
        "Solve accurately. If the OCR text is ambiguous or incomplete, set needs_clarification=true "
        "and explain what is missing instead of inventing content. Provide a concise explanation and confidence (0.0 to 1.0)."
    )


async def process_question_request(req: QuestionAnalyzeRequest) -> AnalyzeQuestionResponse:
    t0 = time.perf_counter()
    model_id = get_active_model()
    req_id = req.request_id

    if req_id and is_request_cancelled(req_id):
        return AnalyzeQuestionResponse(
            status="cancelled",
            request_id=req_id,
            question_type="ambiguous",
            extracted_question=req.question_text,
            choices=[],
            answer="",
            directional_choice=None,
            explanation="Request was cancelled before processing.",
            confidence=0.0,
            ocr_confidence=req.ocr_confidence,
            ocr_status="cancelled",
            processing_time_ms=0.0,
            model_used=model_id,
        )

    if not req.image_base64 and not req.question_text:
        return AnalyzeQuestionResponse(
            status="clarification_needed",
            request_id=req_id,
            question_type="ambiguous",
            extracted_question="",
            choices=[],
            answer="",
            directional_choice=None,
            explanation="",
            confidence=0.0,
            ocr_confidence=req.ocr_confidence,
            ocr_status="empty_input",
            processing_time_ms=0.0,
            model_used=model_id,
            needs_clarification=True,
            clarification_prompt="No screen image or question text was provided.",
        )

    if req.image_base64:
        prompt = (
            "Read the question and all options (A, B, C, D) directly from the attached screen capture. "
            "Solve accurately, extract the exact question and options, and return JSON."
        )
        parsed_question_type = "general"
        parsed_cleaned_question = req.question_text or ""
        parsed_choices: List[ChoiceItem] = []
        ocr_status_label = "vision_capture_ok"
    else:
        parsed = parse_question_structure(
            req.question_text or "",
            provided_options=req.options,
            ocr_confidence=req.ocr_confidence,
        )

        if parsed.needs_clarification:
            elapsed_ms = (time.perf_counter() - t0) * 1000.0
            resp = AnalyzeQuestionResponse(
                status="clarification_needed",
                request_id=req_id,
                question_type="ambiguous",
                extracted_question=parsed.cleaned_question,
                choices=parsed.choices,
                answer="",
                directional_choice=None,
                explanation="",
                confidence=req.ocr_confidence,
                ocr_confidence=req.ocr_confidence,
                ocr_status="low_confidence",
                processing_time_ms=round(elapsed_ms, 2),
                model_used=model_id,
                needs_clarification=True,
                clarification_prompt=parsed.clarification_prompt,
            )
            save_analysis_log(
                request_id=req_id,
                model_used=model_id,
                question_type=resp.question_type,
                extracted_question=resp.extracted_question,
                answer=resp.answer,
                confidence=resp.confidence,
                ocr_confidence=req.ocr_confidence,
                ocr_status=resp.ocr_status,
                processing_time_ms=resp.processing_time_ms,
                needs_clarification=True,
            )
            return resp

        prompt = _build_reasoning_prompt(
            parsed.cleaned_question,
            parsed.choices,
            parsed.question_type,
            req.ocr_confidence,
        )
        parsed_question_type = parsed.question_type
        parsed_cleaned_question = parsed.cleaned_question
        parsed_choices = parsed.choices
        ocr_status_label = "local_ocr_ok"

    task = asyncio.create_task(
        call_openai_reasoning(prompt=prompt, image_base64=req.image_base64)
    )
    if req_id:
        register_active_task(req_id, task)

    try:
        ai_result = await task
    except asyncio.CancelledError:
        elapsed_ms = (time.perf_counter() - t0) * 1000.0
        return AnalyzeQuestionResponse(
            status="cancelled",
            request_id=req_id,
            question_type=parsed_question_type,
            extracted_question=parsed_cleaned_question,
            choices=parsed_choices,
            answer="",
            directional_choice=None,
            explanation="Request was cancelled by user.",
            confidence=0.0,
            ocr_confidence=req.ocr_confidence,
            ocr_status="cancelled",
            processing_time_ms=round(elapsed_ms, 2),
            model_used=model_id,
        )
    except OpenAIProviderError as exc:
        raise HTTPException(status_code=exc.status_code or 502, detail=str(exc)) from exc
    finally:
        if req_id:
            unregister_active_task(req_id)

    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    if req_id and is_request_cancelled(req_id):
        return AnalyzeQuestionResponse(
            status="cancelled",
            request_id=req_id,
            question_type=parsed_question_type,
            extracted_question=parsed_cleaned_question,
            choices=parsed_choices,
            answer="",
            directional_choice=None,
            explanation="Request was cancelled before response delivery.",
            confidence=0.0,
            ocr_confidence=req.ocr_confidence,
            ocr_status="cancelled",
            processing_time_ms=round(elapsed_ms, 2),
            model_used=str(ai_result.get("_model_used") or model_id),
        )

    ans = str(ai_result.get("answer", "")).strip()
    ai_options = ai_result.get("options")
    final_choices: List[ChoiceItem] = list(parsed_choices)
    if isinstance(ai_options, dict) and ai_options:
        extracted_choices: List[ChoiceItem] = []
        for lbl in ("A", "B", "C", "D"):
            val = ai_options.get(lbl) or ai_options.get(lbl.lower())
            if val is not None and str(val).strip():
                extracted_choices.append(ChoiceItem(label=lbl, text=str(val).strip()))
        if extracted_choices:
            final_choices = extracted_choices

    dir_choice = _resolve_directional_choice(ai_result, final_choices)
    used_model = str(ai_result.get("_model_used") or model_id)
    needs_clarification = bool(ai_result.get("needs_clarification", False))

    resp = AnalyzeQuestionResponse(
        status="clarification_needed" if needs_clarification else "ok",
        request_id=req_id,
        question_type=str(ai_result.get("question_type") or parsed_question_type),
        extracted_question=str(ai_result.get("extracted_question") or parsed_cleaned_question),
        choices=final_choices,
        answer=ans,
        directional_choice=dir_choice,
        explanation=str(ai_result.get("explanation", "")),
        confidence=float(ai_result.get("confidence", 0.85)),
        ocr_confidence=req.ocr_confidence,
        ocr_status=ocr_status_label,
        processing_time_ms=round(elapsed_ms, 2),
        model_used=used_model,
        needs_clarification=needs_clarification,
        clarification_prompt=ai_result.get("clarification_prompt"),
        formula=ai_result.get("formula"),
        calculation_steps=ai_result.get("calculation_steps"),
        code_snippet=ai_result.get("code_snippet"),
        expected_output=ai_result.get("expected_output"),
    )

    save_analysis_log(
        request_id=req_id,
        model_used=used_model,
        question_type=resp.question_type,
        extracted_question=resp.extracted_question,
        answer=resp.answer,
        confidence=resp.confidence,
        ocr_confidence=req.ocr_confidence,
        ocr_status=resp.ocr_status,
        processing_time_ms=resp.processing_time_ms,
        needs_clarification=resp.needs_clarification,
    )
    return resp
