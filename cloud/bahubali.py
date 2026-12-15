from contextlib import asynccontextmanager

from fastapi import Depends, FastAPI
from pydantic import BaseModel

from arjun import check_ai_provider_health, get_active_model
from prabhas import process_question_request
from salaar import (
    AnalyzeQuestionResponse,
    QuestionAnalyzeRequest,
    QuestionCancelRequest,
    analysis_semaphore,
    mark_request_cancelled,
    revoke_api_key,
    rotate_api_key,
    settings,
    verify_admin_key,
    verify_api_key,
)
from yash import check_db_health, get_recent_logs, init_database


@asynccontextmanager
async def lifespan(_app: FastAPI):
    init_database()
    yield


maharshi_app = FastAPI(
    title="MAHARSHI Cloud Backend",
    version="1.0.0",
    description="Cloud-first, text-only AI reasoning backend for MAHARSHI powered exclusively by OpenAI.",
    lifespan=lifespan,
)


class KeyActionRequest(BaseModel):
    api_key: str


@maharshi_app.get("/health")
@maharshi_app.get("/api/v1/health")
async def health_check():
    db_ok = check_db_health()
    ai_info = check_ai_provider_health()
    overall = "healthy" if (db_ok and ai_info["configured"]) else "degraded"
    return {
        "status": overall,
        "service": "maharshi-cloud",
        "version": "1.0.0",
        "database_ok": db_ok,
        "ai_provider": ai_info,
    }


@maharshi_app.get("/api/v1/config")
async def get_remote_config(_api_key: str = Depends(verify_api_key)):
    return {
        "provider": "openai",
        "model": get_active_model(),
        "request_timeout_seconds": settings.request_timeout_seconds,
        "rate_limit_per_minute": settings.rate_limit_per_minute,
        "screenshot_uploads_allowed": False,
    }


@maharshi_app.post("/api/v1/question/analyze", response_model=AnalyzeQuestionResponse)
async def analyze_question(
    payload: QuestionAnalyzeRequest,
    _api_key: str = Depends(verify_api_key),
):
    async with analysis_semaphore:
        return await process_question_request(payload)


@maharshi_app.post("/api/v1/question/cancel")
async def cancel_question(
    payload: QuestionCancelRequest,
    _api_key: str = Depends(verify_api_key),
):
    cancelled = mark_request_cancelled(payload.request_id)
    return {"request_id": payload.request_id, "cancelled": True, "task_aborted": cancelled}


@maharshi_app.get("/api/v1/history")
async def get_history(limit: int = 25, _api_key: str = Depends(verify_api_key)):
    return {"items": get_recent_logs(limit=limit)}


@maharshi_app.post("/api/v1/admin/keys/rotate")
async def admin_rotate_key(body: KeyActionRequest, _admin: str = Depends(verify_admin_key)):
    new_key = rotate_api_key(body.api_key)
    return {"rotated": True, "new_key": new_key}


@maharshi_app.post("/api/v1/admin/keys/revoke")
async def admin_revoke_key(body: KeyActionRequest, _admin: str = Depends(verify_admin_key)):
    revoked = revoke_api_key(body.api_key)
    return {"revoked": revoked}
