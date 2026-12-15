import os
import sys
from pathlib import Path
from unittest.mock import AsyncMock, patch

import pytest
from fastapi.testclient import TestClient

CLOUD_DIR = Path(__file__).resolve().parent.parent
if str(CLOUD_DIR) not in sys.path:
    sys.path.insert(0, str(CLOUD_DIR))

os.environ["DATABASE_URL"] = f"sqlite:///{(CLOUD_DIR / 'test_maharshi.db').as_posix()}"
os.environ["MAHARSHI_API_KEYS"] = "test-client-key"
os.environ["OPENAI_API_KEY"] = "sk-test-openai-key-123456"
os.environ["OPENAI_MODEL"] = "qwen/qwen2.5-vl-72b-instruct"
os.environ["REQUIRE_HTTPS"] = "false"

import bahubali  # noqa: E402
import salaar  # noqa: E402
from arjun import OpenAIProviderError  # noqa: E402
from yash import init_database  # noqa: E402


@pytest.fixture(autouse=True)
def _reset_state():
    init_database()
    salaar.rate_limiter._buckets.clear()
    salaar.daily_quota._counts.clear()
    salaar._cancelled_requests.clear()
    yield


client = TestClient(bahubali.maharshi_app)
AUTH = {"Authorization": "Bearer test-client-key"}


def test_health_endpoint():
    resp = client.get("/api/v1/health")
    assert resp.status_code == 200
    data = resp.json()
    assert data["service"] == "maharshi-cloud"
    assert data["ai_provider"]["provider"] == "openai"
    assert data["ai_provider"]["active_model"] == "qwen/qwen2.5-vl-72b-instruct"


def test_remote_model_switching_via_env():
    os.environ["OPENAI_MODEL"] = "google/gemma-3-27b-it"
    resp = client.get("/api/v1/config", headers=AUTH)
    assert resp.status_code == 200
    data = resp.json()
    assert data["model"] == "google/gemma-3-27b-it"
    assert data["screenshot_uploads_allowed"] is False
    os.environ["OPENAI_MODEL"] = "qwen/qwen2.5-vl-72b-instruct"


def test_accepts_vision_image_base64_and_rejects_unknown_fields():
    mock_result = {
        "question_type": "mcq",
        "extracted_question": "For x = [2, 3] and W = [[1, 2], [3, 1]], what is Wx?",
        "options": {"A": "[8, 9]", "B": "[7, 6]", "C": "[5, 9]", "D": "[6, 8]"},
        "answer": "A",
        "directional_choice": "A",
        "explanation": "Wx = [1*2 + 2*3, 3*2 + 1*3] = [8, 9].",
        "confidence": 0.99,
        "_model_used": "qwen/qwen2.5-vl-72b-instruct",
    }
    with patch("prabhas.call_openai_reasoning", new=AsyncMock(return_value=mock_result)):
        resp = client.post(
            "/api/v1/question/analyze",
            headers=AUTH,
            json={"image_base64": "ZmFrZQ=="},
        )
    assert resp.status_code == 200
    assert resp.json()["directional_choice"] == "A"

    bad = client.post(
        "/api/v1/question/analyze",
        headers=AUTH,
        json={"question_text": "hi", "unexpected_field": 123},
    )
    assert bad.status_code == 422


def test_invalid_api_key_rejected():
    resp = client.post(
        "/api/v1/question/analyze",
        headers={"Authorization": "Bearer wrong-key"},
        json={"question_text": "What is 2 + 2?", "ocr_confidence": 0.95},
    )
    assert resp.status_code == 401


def test_low_ocr_confidence_requests_clarification():
    resp = client.post(
        "/api/v1/question/analyze",
        headers=AUTH,
        json={"question_text": "2+2", "ocr_confidence": 0.2},
    )
    assert resp.status_code == 200
    data = resp.json()
    assert data["status"] == "clarification_needed"
    assert data["needs_clarification"] is True


def test_analyze_mcq_success_with_mocked_openai():
    mock_result = {
        "question_type": "mcq",
        "extracted_question": "What is the time complexity of binary search?",
        "answer": "B) O(log n)",
        "directional_choice": "B",
        "explanation": "Binary search halves the search space at each step.",
        "confidence": 0.98,
        "needs_clarification": False,
        "_model_used": "gpt-4o-mini",
    }
    with patch("prabhas.call_openai_reasoning", new=AsyncMock(return_value=mock_result)):
        resp = client.post(
            "/api/v1/question/analyze",
            headers=AUTH,
            json={
                "question_text": "What is the time complexity of binary search?",
                "options": {"A": "O(n)", "B": "O(log n)", "C": "O(n^2)", "D": "O(1)"},
                "ocr_confidence": 0.96,
                "request_id": "req-1",
            },
        )
    assert resp.status_code == 200
    data = resp.json()
    assert data["status"] == "ok"
    assert data["directional_choice"] == "B"
    assert data["model_used"] == "gpt-4o-mini"


def test_cancel_request_marks_cancelled():
    cancel_resp = client.post(
        "/api/v1/question/cancel",
        headers=AUTH,
        json={"request_id": "req-cancel-1"},
    )
    assert cancel_resp.status_code == 200
    assert cancel_resp.json()["cancelled"] is True

    resp = client.post(
        "/api/v1/question/analyze",
        headers=AUTH,
        json={
            "question_text": "What is 5 * 5?",
            "ocr_confidence": 0.95,
            "request_id": "req-cancel-1",
        },
    )
    assert resp.status_code == 200
    assert resp.json()["status"] == "cancelled"


def test_openai_timeout_propagates_504():
    with patch(
        "prabhas.call_openai_reasoning",
        new=AsyncMock(side_effect=OpenAIProviderError("OpenAI request timed out.", 504)),
    ):
        resp = client.post(
            "/api/v1/question/analyze",
            headers=AUTH,
            json={"question_text": "Explain quicksort.", "ocr_confidence": 0.95},
        )
    assert resp.status_code == 504


def test_rate_limit_enforced():
    salaar.rate_limiter.max_requests = 2
    with patch(
        "prabhas.call_openai_reasoning",
        new=AsyncMock(
            return_value={
                "question_type": "general",
                "extracted_question": "What is 1+1?",
                "answer": "2",
                "explanation": "1+1=2",
                "confidence": 0.99,
                "_model_used": "gpt-4o-mini",
            }
        ),
    ):
        for _ in range(2):
            r = client.post(
                "/api/v1/question/analyze",
                headers=AUTH,
                json={"question_text": "What is 1+1?", "ocr_confidence": 0.95},
            )
            assert r.status_code == 200
        r3 = client.post(
            "/api/v1/question/analyze",
            headers=AUTH,
            json={"question_text": "What is 1+1?", "ocr_confidence": 0.95},
        )
        assert r3.status_code == 429
    salaar.rate_limiter.max_requests = salaar.settings.rate_limit_per_minute
