"""D43: a route with `files:` takes multipart/form-data. Each file is kept
aside and the job's data gets its descriptor (`id`, `filename`,
`content_type`, `size`, `sha256`), never its bytes; a step reads them with
`file_bytes` or `file_path`. Uploads a route can't take are refused before a
job starts. On both engines."""

import hashlib
import importlib.util
import json
import time

import pytest
from pydantic import BaseModel
from starlette.testclient import TestClient

from octopus_live import UploadGone, UploadedFile, discard_file, file_bytes, file_path
from octopus_live.engine import OctopusLiveEngine

needs_core = pytest.mark.skipif(importlib.util.find_spec("octopus_core") is None,
                                reason="octopus_core is not installed")
ENGINES = ["python", pytest.param("core", marks=needs_core)]

PNG = b"\x89PNG\r\n\x1a\n" + b"\x00" * 100

BLUEPRINT = """workflow_name: avatars
api:
  - route: /api/v1/avatars
    method: POST
    files:
      - name: avatar
        max_size: 1KB
        types: [image/png, image/jpeg]
      - name: extras
        types: ["image/*"]
        required: false
        multiple: true
        max_count: 2
    steps:
      - {id: save, activity: Save, is_output: true}
  - route: /api/v1/docs
    method: POST
    files: [doc]
    steps:
      - {id: save, activity: SaveDoc, is_output: true}
"""

seen = {}


def _save(data):
    f = data["avatar"]
    raw = file_bytes(f)
    seen["data"] = dict(data)
    seen["path"] = file_path(f)
    return {
        "user": data.get("user"),
        "filename": f["filename"],
        "content_type": f["content_type"],
        "size": f["size"],
        "read": len(raw),
        "same": hashlib.sha256(raw).hexdigest() == f["sha256"],
        "extras": [e["filename"] for e in data.get("extras") or []],
    }


def _engine(tmp_path, mode, blueprint=BLUEPRINT, **kwargs):
    e = OctopusLiveEngine(engine=mode, **kwargs)
    e.register_activity("Save", _save)
    e.register_activity("SaveDoc", lambda d: {"size": d["doc"]["size"]})
    bp = tmp_path / "avatars.yaml"
    bp.write_text(blueprint)
    e.load_blueprint_file(str(bp))
    return e


@pytest.fixture(params=ENGINES)
def client(request, tmp_path):
    seen.clear()
    e = _engine(tmp_path, request.param)
    with TestClient(e.create_api_app()) as c:
        yield c


def test_a_step_reads_the_file_and_the_data_holds_its_descriptor(client):
    r = client.post("/api/v1/avatars?raw=true", data={"user": "ada"},
                    files={"avatar": ("cat.png", PNG, "image/png")})
    assert r.status_code == 200, r.text
    body = r.json()
    out = body["traces"][0]["output"]
    assert out == {"user": "ada", "filename": "cat.png", "content_type": "image/png",
                   "size": len(PNG), "read": len(PNG), "same": True, "extras": []}
    # The job's data has the descriptor, not the bytes.
    stored = body["data"]["avatar"]
    assert set(stored) == {"id", "filename", "content_type", "size", "sha256"}
    assert stored["sha256"] == hashlib.sha256(PNG).hexdigest()
    assert "PNG" not in json.dumps(body)


def test_several_files_under_one_name_are_a_list(client):
    r = client.post("/api/v1/avatars", files=[
        ("avatar", ("cat.png", PNG, "image/png")),
        ("extras", ("a.gif", b"GIF89a", "image/gif")),
        ("extras", ("b.webp", b"RIFF", "image/webp")),
    ])
    assert r.status_code == 200, r.text
    assert r.json()["extras"] == ["a.gif", "b.webp"]
    assert [x["size"] for x in seen["data"]["extras"]] == [6, 4]


def test_an_optional_file_left_out_is_empty(client):
    r = client.post("/api/v1/avatars", files={"avatar": ("cat.png", PNG, "image/png")})
    assert r.status_code == 200, r.text
    assert seen["data"]["extras"] == []


def test_the_query_cant_replace_a_file(client):
    r = client.post("/api/v1/avatars?avatar=forged", files={"avatar": ("cat.png", PNG, "image/png")})
    assert r.status_code == 200, r.text
    assert r.json()["filename"] == "cat.png"


def test_a_file_entry_given_as_a_name_takes_any_type(client):
    r = client.post("/api/v1/docs", files={"doc": ("notes.bin", b"1234", "application/x-whatever")})
    assert r.status_code == 200, r.text
    assert r.json() == {"size": 4}


@pytest.mark.parametrize("kwargs,code,error", [
    ({"json": {"avatar": "x"}}, 415, "UnsupportedMediaTypeException"),
    ({"files": {"avatar": ("cat.gif", b"GIF89a", "image/gif")}}, 415, "UnsupportedMediaTypeException"),
    ({"files": {"avatar": ("big.png", b"x" * 1025, "image/png")}}, 413, "PayloadTooLargeException"),
    ({"data": {"user": "ada"}, "files": {"other": ("o.png", PNG, "image/png")}}, 400, "BadRequestException"),
    ({"data": {"user": "ada", "x": "1"}, "files": {"extras": ("a.png", PNG, "image/png")}}, 400, "MissingFileException"),
    ({"data": {"avatar": "not a file"}, "files": {"extras": ("a.png", PNG, "image/png")}}, 400, "BadRequestException"),
    ({"files": [("avatar", ("a.png", PNG, "image/png")), ("avatar", ("b.png", PNG, "image/png"))]},
     400, "BadRequestException"),
    ({"files": [("avatar", ("a.png", PNG, "image/png"))] + [("extras", ("e.png", PNG, "image/png"))] * 3},
     400, "BadRequestException"),
], ids=["json-body", "type-not-listed", "too-large", "undeclared-file", "missing-file",
        "text-in-a-file-field", "two-of-a-single-file", "over-max-count"])
def test_an_upload_the_route_cant_take_is_refused_before_a_job(client, kwargs, code, error):
    seen.clear()
    r = client.post("/api/v1/avatars", **kwargs)
    assert r.status_code == code, r.text
    assert r.json()["error"] == error
    assert r.json()["status_code"] == code
    assert "X-Job-ID" not in r.headers
    assert seen == {}


def test_a_body_larger_than_the_files_allow_is_refused_unread(client):
    # The route takes 1 KB + 2 x 10 MB + 1 MB of room: say more.
    r = client.post("/api/v1/avatars", content=b"x",
                    headers={"content-type": "multipart/form-data; boundary=b", "content-length": str(30 * 1024 ** 2)})
    assert r.status_code == 413, r.text


def test_a_body_without_a_length_is_counted_as_it_arrives(tmp_path):
    e = _engine(tmp_path, "python", BLUEPRINT.replace("max_count: 2", "max_count: 1")
                .replace("types: [\"image/*\"]", "types: [\"image/*\"]\n        max_size: 1KB"))

    def chunks():
        yield b"--b\r\nContent-Disposition: form-data; name=\"avatar\"; filename=\"a.png\"\r\n"
        yield b"Content-Type: image/png\r\n\r\n"
        for _ in range(3):
            yield b"x" * (1024 * 1024)

    with TestClient(e.create_api_app()) as c:
        r = c.post("/api/v1/avatars", content=chunks(), headers={"content-type": "multipart/form-data; boundary=b"})
    assert r.status_code == 413, r.text


@pytest.mark.parametrize("mode", ENGINES)
def test_a_file_is_gone_after_its_keep_or_when_discarded(tmp_path, mode):
    seen.clear()
    e = _engine(tmp_path, mode, BLUEPRINT.replace("max_size: 1KB", "max_size: 1KB\n        keep: 0.3"))
    with TestClient(e.create_api_app()) as c:
        assert c.post("/api/v1/avatars", files={"avatar": ("cat.png", PNG, "image/png")}).status_code == 200
        f = seen["data"]["avatar"]
        assert file_bytes(UploadedFile(**f)) == PNG
        time.sleep(0.4)
        with pytest.raises(UploadGone):
            file_bytes(f)

        assert c.post("/api/v1/docs", files={"doc": ("d", b"1", "text/plain")}).status_code == 200


def test_discard_and_close_delete_the_bytes(tmp_path):
    seen.clear()
    e = _engine(tmp_path, "python")
    with TestClient(e.create_api_app()) as c:
        c.post("/api/v1/avatars", files={"avatar": ("cat.png", PNG, "image/png")})
        first = seen["data"]["avatar"]
        path = seen["path"]
        discard_file(first)
        with pytest.raises(UploadGone):
            file_bytes(first)
        import os
        assert not os.path.exists(path)
        discard_file(first)  # already gone: fine

        c.post("/api/v1/avatars", files={"avatar": ("cat.png", PNG, "image/png")})
        second = seen["data"]["avatar"]
        assert file_bytes(second) == PNG
    # The app's shutdown closed the engine, which deletes its uploads.
    with pytest.raises(UploadGone):
        file_bytes(second)


def test_a_descriptor_must_carry_the_files_hash(client):
    client.post("/api/v1/avatars", files={"avatar": ("cat.png", PNG, "image/png")})
    f = seen["data"]["avatar"]
    for forged in ({"id": f["id"]}, dict(f, sha256="0" * 64), dict(f, id="../" + f["id"])):
        with pytest.raises(UploadGone):
            file_bytes(forged)
    with pytest.raises(TypeError):
        file_bytes("not a descriptor")


@pytest.mark.parametrize("mode", ENGINES)
def test_a_step_without_its_file_fails_with_410(tmp_path, mode):
    e = _engine(tmp_path, mode)
    e.register_activity("Save", lambda d: {"n": len(file_bytes(dict(d["avatar"], sha256="0" * 64)))})
    with TestClient(e.create_api_app()) as c:
        r = c.post("/api/v1/avatars", files={"avatar": ("cat.png", PNG, "image/png")})
    assert r.status_code == 410, r.text
    assert r.headers["X-Job-ID"]


class Profile(BaseModel):
    user: str
    age: int


@pytest.mark.parametrize("mode", ENGINES)
def test_an_input_model_checks_the_text_fields(tmp_path, mode):
    seen.clear()
    e = _engine(tmp_path, mode, BLUEPRINT.replace("    files:\n      - name: avatar",
                                                  "    input_model: Profile\n    files:\n      - name: avatar", 1))
    e.register_model("Profile", Profile)
    with TestClient(e.create_api_app()) as c:
        bad = c.post("/api/v1/avatars", data={"user": "ada", "age": "old"},
                     files={"avatar": ("cat.png", PNG, "image/png")})
        assert bad.status_code == 422, bad.text
        assert bad.json()["detail"][0]["loc"] == ["age"]
        assert seen == {}
        good = c.post("/api/v1/avatars", data={"user": "ada", "age": "36"},
                      files={"avatar": ("cat.png", PNG, "image/png")})
        assert good.status_code == 200, good.text
        assert seen["data"]["age"] == 36

        body = c.get("/openapi.json").json()["paths"]["/api/v1/avatars"]["post"]["requestBody"]
        schema = body["content"]["multipart/form-data"]["schema"]
        # Each file's picker says what it takes.
        assert schema["properties"]["avatar"] == {
            "type": "string", "format": "binary", "description": "Takes image/png or image/jpeg, up to 1 KB."}
        assert schema["properties"]["extras"] == {
            "type": "array", "items": {"type": "string", "format": "binary"}, "maxItems": 2,
            "description": "Takes up to 2 files: image/*, up to 10 MB each."}
        assert body["content"]["multipart/form-data"]["encoding"] == {
            "avatar": {"contentType": "image/png, image/jpeg"}, "extras": {"contentType": "image/*"}}
        assert "age" in schema["properties"]
        assert set(schema["required"]) == {"user", "age", "avatar"}


@needs_core
def test_an_async_step_reads_the_file_after_the_answer(tmp_path):
    seen.clear()
    got = []

    def later(d):
        time.sleep(0.2)
        got.append(len(file_bytes(d["avatar"])))
        return {}

    e = _engine(tmp_path, "core", BLUEPRINT.replace(
        "      - {id: save, activity: Save, is_output: true}\n  - route: /api/v1/docs",
        "      - {id: save, activity: Save, is_output: true}\n      - {id: later, activity: Later, async: true}\n"
        "  - route: /api/v1/docs", 1))
    e.register_activity("Later", later)
    with TestClient(e.create_api_app()) as c:
        r = c.post("/api/v1/avatars", files={"avatar": ("cat.png", PNG, "image/png")})
        assert r.status_code == 200, r.text
    # The shutdown waited for the async step (D42) before deleting the file.
    assert got == [len(PNG)]


@pytest.mark.parametrize("files,message", [
    ("files: {avatar: {}}", "must be a list"),
    ("files: [{name: avatar, size: 5}]", "unknown key 'size'"),
    ("files: [{max_size: 5}]", "needs a `name`"),
    ("files: [avatar, avatar]", "each file name once"),
    ("files: [job_id]", "sets that name"),
    ("files: [_secret]", "sets that name"),
    ("files: [{name: a, max_size: lots}]", "max_size"),
    ("files: [{name: a, max_size: 0}]", "more than 0"),
    ("files: [{name: a, keep: forever}]", "keep"),
    ("files: [{name: a, types: [png]}]", "media types"),
    ("files: [{name: a, required: 'no'}]", "true or false"),
    ("files: [{name: a, max_count: 3}]", "needs `multiple: true`"),
    ("files: [{name: a, multiple: true, max_count: 0}]", "1 or more"),
], ids=lambda v: v if isinstance(v, str) and v.startswith("files") else None)
def test_a_mistake_in_files_is_refused_when_the_blueprint_loads(tmp_path, files, message):
    e = OctopusLiveEngine(engine="python")
    bp = tmp_path / "bad.yaml"
    bp.write_text(f"workflow_name: bad\napi:\n  - route: /up\n    method: POST\n    {files}\n    steps: []\n")
    with pytest.raises(ValueError, match=message.replace("(", r"\(")):
        e.load_blueprint_file(str(bp))


def test_only_a_route_with_a_body_takes_files(tmp_path):
    e = OctopusLiveEngine(engine="python")
    bp = tmp_path / "bad.yaml"
    bp.write_text("workflow_name: bad\napi:\n  - route: /up\n    method: GET\n    files: [a]\n    steps: []\n")
    with pytest.raises(ValueError, match="POST, PUT or PATCH"):
        e.load_blueprint_file(str(bp))


@pytest.mark.parametrize("value,size", [(512, 512), ("2KB", 2048), ("1.5MB", 1572864), ("1GiB", 1024 ** 3)])
def test_sizes(value, size):
    from octopus_live.uploads import parse_size
    assert parse_size(value, "x") == size


class AvatarIn(BaseModel):
    user: str
    avatar: UploadedFile


@pytest.mark.parametrize("mode", ENGINES)
def test_a_typed_activity_gets_an_uploaded_file(tmp_path, mode):
    e = _engine(tmp_path, mode)

    @e.activity("Save")
    def save(data: AvatarIn) -> dict:
        return {"user": data.user, "name": data.avatar.filename, "n": len(file_bytes(data.avatar))}

    with TestClient(e.create_api_app()) as c:
        r = c.post("/api/v1/avatars", data={"user": "ada"}, files={"avatar": ("cat.png", PNG, "image/png")})
    assert r.status_code == 200, r.text
    assert r.json() == {"user": "ada", "name": "cat.png", "n": len(PNG)}


def test_a_file_of_any_type_says_so_in_the_api_docs(tmp_path):
    e = _engine(tmp_path, "python", BLUEPRINT.replace("files: [doc]", "files: [{name: doc, max_size: 1500}]"))
    with TestClient(e.create_api_app()) as c:
        body = c.get("/openapi.json").json()["paths"]["/api/v1/docs"]["post"]["requestBody"]
    media = body["content"]["multipart/form-data"]
    assert media["schema"]["properties"]["doc"]["description"] == "Takes any type, up to 1500 bytes."
    assert "encoding" not in media
