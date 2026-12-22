#!/usr/bin/env python3
"""Stage character view files and run the installed Modly UniRig process."""

import argparse
import hmac
import json
import os
import re
import subprocess
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path, PurePosixPath


KEY = r"[0-9a-f]{32}"
VIEW = re.compile(rf"/views/({KEY})/((?:right|back|left)\.(?:png|jpg|webp))\Z")
RIG = re.compile(rf"/rig/({KEY})\Z")
RENAMED_RIG = re.compile(rf"/rigs/({KEY})/rig\.glb\Z")


class Companion:
    def __init__(self, workspace, python, processor, token):
        self.workspace = workspace
        self.python = python
        self.processor = processor
        self.token = token
        self.lock = threading.Lock()
        self.gpu = threading.Lock()
        self.runs = {}
        self.directory("jobs").mkdir(parents=True, exist_ok=True)

    def directory(self, key):
        result = (self.workspace / "ConceptForge" / "character-inputs" / key).resolve()
        if not result.is_relative_to(self.workspace / "ConceptForge"):
            raise ValueError("invalid character staging directory")
        return result

    def workspace_mesh(self, value):
        if not isinstance(value, str) or not value.startswith("/workspace/"):
            raise ValueError("expected a Modly workspace mesh URL")
        name = value.removeprefix("/workspace/")
        path = PurePosixPath(name)
        if any(part in ("", ".", "..") or "\\" in part or ":" in part for part in name.split("/")):
            raise ValueError("invalid mesh path")
        absolute = self.workspace.joinpath(*path.parts).resolve(strict=True)
        if not absolute.is_relative_to(self.workspace / "ConceptForge") or absolute.suffix.lower() != ".glb" or not absolute.is_file():
            raise ValueError("mesh must be a ConceptForge GLB in the Modly workspace")
        return absolute

    def status(self, key, mesh=None, attempt=0, params=None):
        with self.lock:
            run = self.runs.get(key)
            marker = self.directory("jobs") / (key + ".json")
            if run is None and marker.exists():
                run = self.runs[key] = json.loads(marker.read_text(encoding="utf-8"))
            if mesh is None:
                return dict(run) if run is not None else None
            if run is not None and run["mesh"] != str(mesh):
                raise ValueError("request ID already refers to another input mesh")
            if run is None or (run["status"] == "error" and attempt > run["attempt"]):
                run = self.runs[key] = dict(status="running", progress=0, mesh=str(mesh), attempt=attempt)
                threading.Thread(target=self.rig, args=(run, marker, mesh, params or {}), daemon=True).start()
            return dict(run)

    def rig(self, run, marker, mesh, options):
        try:
            with self.gpu:
                payload = {
                    "input": {"filePath": str(mesh), "nodeId": "rig-mesh"},
                    "workspaceDir": str(self.workspace),
                    "params": {"metadata_mode": options.get("metadata_mode", "auto"), **({"generation_profile": options["generation_profile"]} if "generation_profile" in options else {})},
                }
                with subprocess.Popen(
                    [str(self.python), "-u", str(self.processor)],
                    cwd=self.processor.parent, text=True, encoding="utf-8", errors="replace",
                    stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                ) as proc:
                    proc.stdin.write(json.dumps(payload) + "\n")
                    proc.stdin.close()
                    result = None
                    error = None
                    for line in proc.stdout:
                        try:
                            event = json.loads(line)
                        except ValueError:
                            continue
                        if event["type"] == "progress":
                            with self.lock:
                                run["progress"] = event["percent"]
                        elif event["type"] == "done":
                            result = event["result"]["filePath"]
                        elif event["type"] == "error":
                            error = event["message"]
                    if proc.wait() or not result:
                        raise RuntimeError(error or "UniRig did not return a rigged mesh")
                path = Path(result).resolve(strict=True)
                relative = path.relative_to(self.workspace)
                if path.suffix.lower() != ".glb" or not path.is_file():
                    raise ValueError("UniRig did not return a GLB in the Modly workspace")
                with self.lock:
                    finished = {**run, "status": "done", "path": "/workspace/" + relative.as_posix()}
                    temp = marker.with_suffix(".tmp")
                    temp.write_text(json.dumps(finished), encoding="utf-8")
                    temp.replace(marker)
                    run.update(finished)
        except Exception as error:
            with self.lock:
                run.update(status="error", error=str(error))


class Handler(BaseHTTPRequestHandler):
    def reply(self, status, value):
        data = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def authorized(self):
        token = self.server.companion.token
        if not token:
            return True
        expected = ("Bearer " + token).encode()
        provided = self.headers.get("Authorization", "").encode()
        if hmac.compare_digest(expected, provided):
            return True
        self.reply(401, {"error": "authorization required"})
        return False

    def body(self, maximum):
        length = int(self.headers.get("Content-Length", "0"))
        if not 0 < length <= maximum:
            raise ValueError("invalid request size")
        body = self.rfile.read(length)
        if len(body) != length:
            raise ValueError("request body is incomplete")
        return body

    def do_GET(self):
        if not self.authorized():
            return
        if self.path == "/health":
            self.reply(200, {"status": "ok"})
            return
        match = RIG.fullmatch(self.path)
        run = self.server.companion.status(match[1]) if match else None
        if run is not None:
            self.reply(200, run)
        else:
            self.reply(404, {"error": "not found"})

    def do_PUT(self):
        if not self.authorized():
            return
        renamed = RENAMED_RIG.fullmatch(self.path)
        if renamed:
            # A rig with standard bone names, so Kimodo can map its skeleton.
            try:
                body = self.body(256 * 1024 * 1024)
                if not body.startswith(b"glTF"):
                    raise ValueError("expected a GLB file")
                directory = self.server.companion.directory(renamed[1])
                directory.mkdir(parents=True, exist_ok=True)
                path = directory / "rig.glb"
                with self.server.companion.lock:
                    temp = path.with_suffix(".upload")
                    temp.write_bytes(body)
                    temp.replace(path)
                relative = path.relative_to(self.server.companion.workspace)
                self.reply(200, {"path": "/workspace/" + relative.as_posix()})
            except (ValueError, OSError) as error:
                self.reply(400, {"error": str(error)})
            return
        match = VIEW.fullmatch(self.path)
        if not match:
            self.reply(404, {"error": "not found"})
            return
        try:
            body = self.body(32 * 1024 * 1024)
            directory = self.server.companion.directory(match[1])
            directory.mkdir(parents=True, exist_ok=True)
            path = directory / match[2]
            with self.server.companion.lock:
                temp = path.with_suffix(".upload")
                temp.write_bytes(body)
                temp.replace(path)
            # Pixal3D's additional image inputs use native absolute file paths.
            self.reply(200, {"path": str(path)})
        except (ValueError, OSError) as error:
            self.reply(400, {"error": str(error)})

    def do_POST(self):
        if not self.authorized():
            return
        match = RIG.fullmatch(self.path)
        if not match:
            self.reply(404, {"error": "not found"})
            return
        try:
            request = json.loads(self.body(4096))
            if not isinstance(request, dict) or type(request.get("attempt")) is not int or request["attempt"] < 0:
                raise ValueError("invalid rig request")
            mesh = self.server.companion.workspace_mesh(request.get("mesh"))
            options = {}
            for name, allowed in (("generation_profile", ("articulationxl", "vroid")), ("metadata_mode", ("auto", "legacy", "humanoid"))):
                if name in request:
                    if request[name] not in allowed:
                        raise ValueError(f"invalid {name}")
                    options[name] = request[name]
            self.reply(200, self.server.companion.status(match[1], mesh, request["attempt"], options))
        except (ValueError, OSError) as error:
            self.reply(400, {"error": str(error)})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workspace", type=Path, required=True, help="Modly's workspace directory")
    parser.add_argument("--processor", type=Path, required=True, help="UniRig extension's processor.py")
    parser.add_argument("--python", type=Path, required=True, help="Python executable used to run the UniRig processor")
    parser.add_argument("--port", type=int, default=8767)
    args = parser.parse_args()
    token = os.environ.get("CONCEPTFORGE_CHARACTER_TOKEN", "")
    if token and len(token) < 32:
        parser.error("CONCEPTFORGE_CHARACTER_TOKEN must be at least 32 characters when set")
    workspace, python, processor = (value.expanduser().absolute() for value in (args.workspace, args.python, args.processor))
    if not workspace.is_dir() or not python.is_file() or not processor.is_file():
        parser.error("workspace, Python and the UniRig processor must exist")
    with ThreadingHTTPServer(("0.0.0.0", args.port), Handler) as server:
        server.companion = Companion(workspace.resolve(), python, processor, token)
        print(f"ConceptForge character companion listening on 0.0.0.0:{args.port}", flush=True)
        server.serve_forever()


if __name__ == "__main__":
    main()
