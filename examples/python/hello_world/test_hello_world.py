import os
import sys

from fastapi.testclient import TestClient

sys.path.insert(0, os.path.abspath(os.path.join(os.path.dirname(__file__), "../../../python/src")))
sys.path.insert(0, os.path.abspath(os.path.dirname(__file__)))

from server import app  # noqa: E402

client = TestClient(app)


def test_hello():
    res = client.post("/api/v1/hello", json={"name": "ada"})
    assert res.status_code == 200
    assert res.json()["message"] == "Hello, Ada!"


def test_hello_vip():
    res = client.post("/api/v1/hello", json={"name": "ada", "vip": True})
    assert res.status_code == 200
    assert res.json()["message"] == "Welcome back, Ada! Your usual table is ready."


def test_no_name_is_a_400():
    res = client.post("/api/v1/hello", json={})
    assert res.status_code == 400
    assert "Tell us your name" in res.text


def test_the_visualizer_draws_the_route():
    assert client.get("/visualizer?domain=hello_world").status_code == 200
    graph = client.get("/api/v1.0.0/hello_world/diagram/x6").json()
    ids = " ".join(n["id"] for n in graph["nodes"])
    for step in ("step_check_name", "step_vip_greeting", "step_greeting", "step_reply"):
        assert step in ids
