"""D44: a retried upload is the same request. Each upload gets a new
descriptor id, so the engine lists the ids it gave under `_uploads`, and the
fingerprint (D32) counts each of those files by what the client sent, without
its id. A retry under the same job ID gets the first answer; a repeat that is
answered or refused without a run lets go of the files it sent. On both
engines."""

import importlib.util

import pytest
from starlette.testclient import TestClient

from octopus_live.domain.services.job_ids import UPLOADS, request_origin
from octopus_live.engine import OctopusLiveEngine
from octopus_live.uploads import _store

needs_core = pytest.mark.skipif(importlib.util.find_spec("octopus_core") is None,
                                reason="octopus_core is not installed")
ENGINES = ["python", pytest.param("core", marks=needs_core)]

PNG = b"\x89PNG\r\n\x1a\n" + b"\x00" * 100
OTHER_PNG = b"\x89PNG\r\n\x1a\n" + b"\x01" * 100

BLUEPRINT = """workflow_name: photos
api:
  - route: /api/v1/orders/{order_id}/photos
    method: POST
    status_code: 201
    files:
      - name: photo
        max_size: 1KB
        types: [image/png]
      - name: extras
        required: false
        multiple: true
    steps:
      - {id: attach, activity: Attach, is_output: true}
  - route: /api/v1/notes
    method: POST
    steps:
      - {id: note, activity: Note, is_output: true}
"""

calls = []


def _attach(data):
    calls.append(data["photo"]["id"])
    return {"order_id": data["order_id"], "sha256": data["photo"]["sha256"], "attempt": len(calls)}


@pytest.fixture(params=ENGINES)
def client(request, tmp_path):
    calls.clear()
    e = OctopusLiveEngine(engine=request.param)
    e.register_activity("Attach", _attach)
    e.register_activity("Note", lambda d: {"uploads": d.get(UPLOADS, "absent")})
    bp = tmp_path / "photos.yaml"
    bp.write_text(BLUEPRINT)
    e.load_blueprint_file(str(bp))
    with TestClient(e.create_api_app()) as c:
        yield c


def _attach_photo(c, job_id, content=PNG, note="broken", extras=()):
    files = [("photo", ("mug.png", content, "image/png"))]
    files += [("extras", (f"x{i}.png", x, "image/png")) for i, x in enumerate(extras)]
    return c.post("/api/v1/orders/o-1/photos", data={"note": note}, files=files, headers={"X-Job-ID": job_id})


def _kept():
    with _store._lock:
        return len(_store._entries)


def test_a_retried_upload_gets_the_first_answer_and_lets_go_of_its_copy(client):
    before = _kept()
    first = _attach_photo(client, "photo-1", extras=[PNG, OTHER_PNG])
    assert first.status_code == 201, first.text
    assert _kept() == before + 3            # the first job's files: Attach didn't discard them

    retry = _attach_photo(client, "photo-1", extras=[PNG, OTHER_PNG])
    assert (retry.status_code, retry.json()) == (201, first.json())
    assert retry.headers["X-Job-ID"] == "photo-1"
    assert len(calls) == 1                  # the job ran once
    assert _kept() == before + 3            # the retry's copies are gone


@pytest.mark.parametrize("change", [
    {"content": OTHER_PNG},                 # other bytes
    {"note": "lost"},                       # another text field
    {"extras": [PNG]},                      # another file beside it
])
def test_a_different_upload_under_the_same_job_id_is_refused(client, change):
    before = _kept()
    assert _attach_photo(client, "photo-2").status_code == 201
    refused = _attach_photo(client, "photo-2", **change)
    assert refused.status_code == 422, refused.text
    assert refused.json()["error"] == "JobIdReused"
    assert len(calls) == 1
    assert _kept() == before + 1            # the refused request's file is gone


def test_a_client_cant_send_uploads(client):
    r = client.post("/api/v1/notes", json={"_uploads": ["anything"], "text": "hi"})
    assert r.status_code == 200, r.text
    assert r.json() == {"uploads": "absent"}


def _descriptor(file_id, sha="s1"):
    return {"id": file_id, "filename": "mug.png", "content_type": "image/png", "size": 3, "sha256": sha}


def test_the_fingerprint_leaves_out_only_the_ids_the_engine_listed():
    def origin(file_id, sha="s1", listed=True):
        p = {"note": "broken", "photo": _descriptor(file_id, sha), "extras": [_descriptor(file_id + "x", sha)]}
        if listed:
            p[UPLOADS] = [file_id, file_id + "x"]
        return request_origin(p)["sha256"]

    assert origin("a1") == origin("b2")
    assert origin("a1") != origin("b2", sha="s2")
    # An object the client sent itself (no `_uploads`) keeps its id.
    assert origin("a1", listed=False) != origin("b2", listed=False)
