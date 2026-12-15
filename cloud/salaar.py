import asyncio
import logging
import os
import re
import secrets
import time
from collections import defaultdict, deque
from datetime import date
from pathlib import Path
from typing import Any, Deque, Dict, Optional, Set, Tuple

from fastapi import Depends, HTTPException, Request, status
from fastapi.security import HTTPAuthorizationCredentials, HTTPBearer
from pydantic import BaseModel, ConfigDict, Field, field_validator


def _load_dotenv_if_present() -> None:
    cloud_dir = Path(__file__).resolve().parent
    for env_path in (cloud_dir / ".env", cloud_dir.parent / ".env"):
        if not env_path.is_file():
            continue
        for raw_line in env_path.read_text(encoding="utf-8-sig").splitlines():
            line = raw_line.strip()
            if not line or line.startswith("#") or "=" not in line:
                continue
            key, val = line.split("=", 1)
            key = key.strip()
            val = val.strip().strip('"').strip("'")
            if key and key not in os.environ:
                os.environ[key] = val


_load_dotenv_if_present()


def get_env(name: str, default: str = "") -> str:
    return os.getenv(name, default).strip()


_SECRET_RE = re.compile(
    r"(Bearer\s+[A-Za-z0-9\-_\.=]+|sk-[A-Za-z0-9\-_]+|image_base64['\"]?\s*:\s*['\"][^'\"]+)",
    re.IGNORECASE,
)


class SecretRedactingFilter(logging.Filter):
    def filter(self, record: logging.LogRecord) -> bool:
        if isinstance(record.msg, str):
            record.msg = _SECRET_RE.sub("[REDACTED]", record.msg)
        return True


def get_sanitized_logger(name: str = "maharshi.cloud") -> logging.Logger:
    logger = logging.getLogger(name)
    if not logger.handlers:
        handler = logging.StreamHandler()
        handler.setFormatter(logging.Formatter("%(asctime)s [%(levelname)s] %(name)s: %(message)s"))
        handler.addFilter(SecretRedactingFilter())
        logger.addHandler(handler)
        logger.setLevel(logging.INFO)
    return logger


logger = get_sanitized_logger()


class CloudSettings:
    """Cloud backend configuration loaded from environment variables (e.g. Railway)."""

    def __init__(self) -> None:
        raw_keys = get_env("MAHARSHI_API_KEYS", "maharshi-dev-key-change-me")
        self.api_keys: Set[str] = {k.strip() for k in raw_keys.split(",") if k.strip()}
        self.admin_api_key = get_env("MAHARSHI_ADMIN_KEY", "")
        self.database_url = get_env("DATABASE_URL", "sqlite:///./maharshi_cloud.db")

        # Hosted OpenAI-compatible API configuration (supports OpenAI or OpenRouter from pawan_project)
        self.openai_api_key = get_env("OPENAI_API_KEY") or get_env("OPENROUTER_API_KEY")
        self.openai_base_url = (
            get_env("OPENAI_BASE_URL")
            or get_env("OPENROUTER_BASE_URL")
            or ("https://openrouter.ai/api/v1" if get_env("OPENROUTER_API_KEY") else "https://api.openai.com/v1")
        )
        self.openai_model = (
            get_env("OPENAI_MODEL")
            or get_env("OPENROUTER_MODEL")
            or "qwen/qwen2.5-vl-72b-instruct"
        )

        self.rate_limit_per_minute = int(get_env("RATE_LIMIT_PER_MINUTE", "30"))
        self.daily_quota_per_key = int(get_env("DAILY_QUOTA_PER_KEY", "500"))
        self.max_concurrent_requests = int(get_env("MAX_CONCURRENT_REQUESTS", "10"))
        self.request_timeout_seconds = float(get_env("REQUEST_TIMEOUT_SECONDS", "30"))
        self.max_question_chars = int(get_env("MAX_QUESTION_CHARS", "16000"))
        self.require_https = get_env("REQUIRE_HTTPS", "false").lower() == "true"


settings = CloudSettings()
bearer_scheme = HTTPBearer(auto_error=False)
analysis_semaphore = asyncio.Semaphore(settings.max_concurrent_requests)

# Active cancellation registry keyed by request_id
_cancelled_requests: Set[str] = set()
_active_tasks: Dict[str, asyncio.Task[Any]] = {}


def mark_request_cancelled(request_id: str) -> bool:
    if not request_id:
        return False
    _cancelled_requests.add(request_id)
    task = _active_tasks.get(request_id)
    if task and not task.done():
        task.cancel()
        return True
    return False


def is_request_cancelled(request_id: str) -> bool:
    return bool(request_id) and request_id in _cancelled_requests


def register_active_task(request_id: str, task: asyncio.Task[Any]) -> None:
    if request_id:
        _active_tasks[request_id] = task


def unregister_active_task(request_id: str) -> None:
    if request_id:
        _active_tasks.pop(request_id, None)


class RateLimiter:
    def __init__(self, max_requests: int = 30, window_seconds: int = 60) -> None:
        self.max_requests = max_requests
        self.window_seconds = window_seconds
        self._buckets: Dict[str, Deque[float]] = defaultdict(deque)

    def check(self, key: str) -> None:
        now = time.monotonic()
        q = self._buckets[key]
        cutoff = now - self.window_seconds
        while q and q[0] < cutoff:
            q.popleft()
        if len(q) >= self.max_requests:
            raise HTTPException(
                status_code=status.HTTP_429_TOO_MANY_REQUESTS,
                detail="Rate limit exceeded. Please wait before sending more requests.",
            )
        q.append(now)


class DailyQuotaTracker:
    def __init__(self, max_daily: int = 500) -> None:
        self.max_daily = max_daily
        self._counts: Dict[Tuple[str, str], int] = defaultdict(int)

    def check_and_increment(self, key: str) -> None:
        today = date.today().isoformat()
        bucket = (key, today)
        if self._counts[bucket] >= self.max_daily:
            raise HTTPException(
                status_code=status.HTTP_429_TOO_MANY_REQUESTS,
                detail="Daily API quota exceeded for this key.",
            )
        self._counts[bucket] += 1


rate_limiter = RateLimiter(max_requests=settings.rate_limit_per_minute)
daily_quota = DailyQuotaTracker(max_daily=settings.daily_quota_per_key)


def verify_api_key(
    request: Request,
    credentials: Optional[HTTPAuthorizationCredentials] = Depends(bearer_scheme),
) -> str:
    if settings.require_https:
        proto = request.headers.get("x-forwarded-proto", request.url.scheme)
        if proto.lower() != "https":
            raise HTTPException(
                status_code=status.HTTP_403_FORBIDDEN,
                detail="HTTPS is required for all MAHARSHI cloud requests.",
            )

    if credentials is None or credentials.scheme.lower() != "bearer":
        raise HTTPException(
            status_code=status.HTTP_401_UNAUTHORIZED,
            detail="Missing or invalid Authorization Bearer token.",
        )

    token = credentials.credentials.strip()
    if not any(secrets.compare_digest(token, valid) for valid in settings.api_keys):
        raise HTTPException(
            status_code=status.HTTP_401_UNAUTHORIZED,
            detail="Invalid MAHARSHI API key.",
        )

    rate_limiter.check(token)
    daily_quota.check_and_increment(token)
    return token


def verify_admin_key(
    credentials: Optional[HTTPAuthorizationCredentials] = Depends(bearer_scheme),
) -> str:
    if not settings.admin_api_key:
        raise HTTPException(
            status_code=status.HTTP_403_FORBIDDEN,
            detail="Admin operations are disabled (MAHARSHI_ADMIN_KEY not configured).",
        )
    if credentials is None or not secrets.compare_digest(credentials.credentials.strip(), settings.admin_api_key):
        raise HTTPException(
            status_code=status.HTTP_401_UNAUTHORIZED,
            detail="Invalid admin key.",
        )
    return credentials.credentials.strip()


def rotate_api_key(old_key: str) -> str:
    new_key = "mhr_" + secrets.token_urlsafe(24)
    settings.api_keys.discard(old_key)
    settings.api_keys.add(new_key)
    return new_key


def revoke_api_key(target_key: str) -> bool:
    if target_key in settings.api_keys:
        settings.api_keys.remove(target_key)
        return True
    return False


class ChoiceItem(BaseModel):
    label: str
    text: str


class QuestionAnalyzeRequest(BaseModel):
    """
    Accepts either in-memory captured image_base64 (for multimodal vision inference)
    or extracted question_text (or both).
    """

    model_config = ConfigDict(extra="forbid")

    question_text: Optional[str] = Field(default=None, max_length=16000)
    image_base64: Optional[str] = Field(default=None, max_length=12_000_000)
    options: Dict[str, str] = Field(default_factory=dict)
    ocr_confidence: float = Field(default=1.0, ge=0.0, le=1.0)
    request_id: Optional[str] = Field(default=None, max_length=128)
    cursor_x: int = 0
    cursor_y: int = 0
    monitor_dpi: int = Field(default=96, ge=48, le=960)
    client_version: str = Field(default="1.0.0", max_length=32)

    @field_validator("question_text")
    @classmethod
    def validate_question_text(cls, v: Optional[str]) -> Optional[str]:
        if v is None:
            return None
        cleaned = v.strip()
        return cleaned if cleaned else None


class QuestionCancelRequest(BaseModel):
    model_config = ConfigDict(extra="forbid")
    request_id: str = Field(..., min_length=1, max_length=128)


class AnalyzeQuestionResponse(BaseModel):
    status: str  # ok | clarification_needed | cancelled | error
    request_id: Optional[str] = None
    question_type: str
    extracted_question: str
    choices: list[ChoiceItem] = Field(default_factory=list)
    answer: str
    directional_choice: Optional[str] = None
    explanation: str
    confidence: float
    ocr_confidence: float
    ocr_status: str
    processing_time_ms: float
    model_used: str
    needs_clarification: bool = False
    clarification_prompt: Optional[str] = None
    formula: Optional[str] = None
    calculation_steps: Optional[str] = None
    code_snippet: Optional[str] = None
    expected_output: Optional[str] = None
