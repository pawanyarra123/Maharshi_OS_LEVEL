import sqlite3
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List

from salaar import logger, settings

try:
    import psycopg2
    import psycopg2.extras
    HAS_PSYCOPG2 = True
except ImportError:
    HAS_PSYCOPG2 = False


def _is_postgres() -> bool:
    return settings.database_url.startswith("postgres://") or settings.database_url.startswith("postgresql://")


def _sqlite_path() -> Path:
    url = settings.database_url
    if url.startswith("sqlite:///"):
        raw = url[len("sqlite:///"):]
        return Path(raw).resolve()
    return Path("./maharshi_cloud.db").resolve()


def init_database() -> None:
    if _is_postgres():
        if not HAS_PSYCOPG2:
            raise RuntimeError("psycopg2-binary is required for PostgreSQL DATABASE_URL")
        with psycopg2.connect(settings.database_url) as conn:
            with conn.cursor() as cur:
                cur.execute(
                    """
                    CREATE TABLE IF NOT EXISTS analysis_logs (
                        id SERIAL PRIMARY KEY,
                        created_at TIMESTAMPTZ NOT NULL,
                        request_id TEXT,
                        model_used TEXT NOT NULL,
                        question_type TEXT NOT NULL,
                        extracted_question TEXT NOT NULL,
                        answer TEXT NOT NULL,
                        confidence DOUBLE PRECISION NOT NULL,
                        ocr_confidence DOUBLE PRECISION NOT NULL,
                        ocr_status TEXT NOT NULL,
                        processing_time_ms DOUBLE PRECISION NOT NULL,
                        needs_clarification BOOLEAN NOT NULL
                    )
                    """
                )
            conn.commit()
    else:
        db_path = _sqlite_path()
        db_path.parent.mkdir(parents=True, exist_ok=True)
        with sqlite3.connect(db_path) as conn:
            conn.execute(
                """
                CREATE TABLE IF NOT EXISTS analysis_logs (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    created_at TEXT NOT NULL,
                    request_id TEXT,
                    model_used TEXT NOT NULL,
                    question_type TEXT NOT NULL,
                    extracted_question TEXT NOT NULL,
                    answer TEXT NOT NULL,
                    confidence REAL NOT NULL,
                    ocr_confidence REAL NOT NULL,
                    ocr_status TEXT NOT NULL,
                    processing_time_ms REAL NOT NULL,
                    needs_clarification INTEGER NOT NULL
                )
                """
            )
            conn.commit()


def check_db_health() -> bool:
    try:
        if _is_postgres():
            with psycopg2.connect(settings.database_url) as conn:
                with conn.cursor() as cur:
                    cur.execute("SELECT 1")
            return True
        else:
            with sqlite3.connect(_sqlite_path()) as conn:
                conn.execute("SELECT 1")
            return True
    except Exception as exc:
        logger.warning("Database health check failed: %s", exc)
        return False


def save_analysis_log(
    *,
    request_id: str | None,
    model_used: str,
    question_type: str,
    extracted_question: str,
    answer: str,
    confidence: float,
    ocr_confidence: float,
    ocr_status: str,
    processing_time_ms: float,
    needs_clarification: bool,
) -> None:
    now_iso = datetime.now(timezone.utc).isoformat()
    q_preview = extracted_question[:2000]
    a_preview = answer[:2000]
    try:
        if _is_postgres():
            with psycopg2.connect(settings.database_url) as conn:
                with conn.cursor() as cur:
                    cur.execute(
                        """
                        INSERT INTO analysis_logs (
                            created_at, request_id, model_used, question_type,
                            extracted_question, answer, confidence, ocr_confidence,
                            ocr_status, processing_time_ms, needs_clarification
                        ) VALUES (%s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s)
                        """,
                        (
                            now_iso, request_id, model_used, question_type,
                            q_preview, a_preview, confidence, ocr_confidence,
                            ocr_status, processing_time_ms, needs_clarification,
                        ),
                    )
                conn.commit()
        else:
            with sqlite3.connect(_sqlite_path()) as conn:
                conn.execute(
                    """
                    INSERT INTO analysis_logs (
                        created_at, request_id, model_used, question_type,
                        extracted_question, answer, confidence, ocr_confidence,
                        ocr_status, processing_time_ms, needs_clarification
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                    """,
                    (
                        now_iso, request_id, model_used, question_type,
                        q_preview, a_preview, confidence, ocr_confidence,
                        ocr_status, processing_time_ms, int(needs_clarification),
                    ),
                )
                conn.commit()
    except Exception as exc:
        logger.warning("Failed to save analysis log: %s", exc)


def get_recent_logs(limit: int = 25) -> List[Dict[str, Any]]:
    capped = max(1, min(limit, 100))
    try:
        if _is_postgres():
            with psycopg2.connect(settings.database_url) as conn:
                with conn.cursor(cursor_factory=psycopg2.extras.RealDictCursor) as cur:
                    cur.execute(
                        "SELECT id, created_at, request_id, model_used, question_type, extracted_question, answer, confidence, ocr_confidence, ocr_status, processing_time_ms, needs_clarification FROM analysis_logs ORDER BY id DESC LIMIT %s",
                        (capped,),
                    )
                    return [dict(row) for row in cur.fetchall()]
        else:
            with sqlite3.connect(_sqlite_path()) as conn:
                conn.row_factory = sqlite3.Row
                rows = conn.execute(
                    "SELECT id, created_at, request_id, model_used, question_type, extracted_question, answer, confidence, ocr_confidence, ocr_status, processing_time_ms, needs_clarification FROM analysis_logs ORDER BY id DESC LIMIT ?",
                    (capped,),
                ).fetchall()
                return [dict(r) for r in rows]
    except Exception as exc:
        logger.warning("Failed to read recent logs: %s", exc)
        return []
