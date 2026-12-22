# SPDX-License-Identifier: MPL-2.0
"""Run synthetic local tests with an ephemeral DB, sandbox and read-only source root."""

import argparse
import contextlib
import hashlib
import io
import json
import os
import secrets
import signal
import socket
import subprocess as sp
import tarfile
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import zipfile
from pathlib import Path


class Service:
    def __init__(self, base, token, seconds=1800):
        self.base, self.token = base, token
        self.seconds = seconds
        self.client = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def call(self, path, body=None):
        binary = isinstance(body, bytes)
        if not binary and body is not None:
            body = json.dumps(body).encode()
        request = urllib.request.Request(
            self.base + path,
            body,
            {
                "Content-Type": "application/octet-stream" if binary else "application/json",
                "Authorization": "Bearer " + self.token,
            },
        )
        with self.client.open(request, timeout=300) as res:
            return json.load(res)

    def upload(self, name, data, patch=False):
        query = urllib.parse.urlencode({"name": name, "patch_test": str(patch).lower()})
        obj = self.call("artifact-upload/" + self.task + "?" + query, data)["result"]
        assert obj["sha256"] == hashlib.sha256(data).hexdigest()
        return obj["id"]

    def start(self, op, **kw):
        return self.call("artifact-jobs", dict(operation=op, task_id=self.task, **kw))["id"]

    def wait(self, job, expected="complete", interrupt=None):
        deadline = time.monotonic() + self.seconds + 60
        while time.monotonic() < deadline:
            result = next(x for x in self.call("artifact-jobs") if x["id"] == job)
            if result["state"] not in ("queued", "running", "pausing", "cancelling"):
                assert result["state"] == expected, result
                print(
                    result["operation"],
                    result["state"],
                    result["progress"],
                    result["error"] or "",
                    flush=True,
                )
                return result
            if interrupt and result["progress"] > 0:
                self.call("artifact-jobs/" + job + "/" + interrupt, {})
                interrupt = None
            time.sleep(0.075)
        raise TimeoutError(job)

    def inspect(self, ids, password="", expected="complete"):
        return self.wait(self.start("inspect", ids=ids, credential=password), expected)


@contextlib.contextmanager
def local(root, args, source=None, *, resume_task=None):
    root = root.resolve()
    # Stop dotenv's parent-directory search even when this checkout has a live .env.
    if resume_task is None:
        (root / ".env").touch(exist_ok=False)
        (root / "src").mkdir()
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = str(sock.getsockname()[1])
    token = secrets.token_hex(32)
    env = {
        "HOST": "127.0.0.1",
        "PORT": port,
        "ADMIN_TOKEN": token,
        "DATABASE_URL": "sqlite:" + str(root / "test.db"),
        "AGENT_SANDBOX_DIR": str(root / "out"),
        "AGENT_NAS_ROOTS": str(source or root / "src"),
        "AGENT_BINARY_PATCHER_BIN": args.patcher or "",
        "ARTIFACT_MEMORY_BYTES": str(2 << 30),
        "ARTIFACT_SECONDS": str(args.seconds),
    }
    with sp.Popen([Path(args.binary).resolve()], cwd=root, env=env, stdout=sp.DEVNULL) as proc:
        api = Service("http://127.0.0.1:" + port + "/api/", token, args.seconds)
        try:
            for _ in range(100):
                try:
                    api.call("health")
                    break
                except OSError:
                    if proc.poll() is not None:
                        raise
                    time.sleep(0.05)
            api.task = resume_task or api.call("artifacts", {})["task_id"]
            yield api, proc.pid
        finally:
            proc.terminate()
            try:
                proc.wait(5)
            except sp.TimeoutExpired:
                proc.kill()


def big(api, root, pid):
    import psutil

    limit = (4 << 30) + 131071
    digest = hashlib.sha256()
    source = root / "src" / "large.zip"
    block = bytes(range(256)) * 4096
    with (
        zipfile.ZipFile(source, "w", allowZip64=True) as arc,
        arc.open("large.dat", "w", force_zip64=True) as dst,
    ):
        for start in range(0, limit, len(block)):
            buf = block[: limit - start]
            dst.write(buf)
            digest.update(buf)
    proc = psutil.Process(pid)
    peak = [0, 0]
    stop = threading.Event()

    def monitor():
        while not stop.wait(0.05):
            try:
                rss = sum(p.memory_info().rss for p in [proc] + proc.children(recursive=True))
                # Decoder inputs are private hard links to originals. Count each inode once.
                allocated = {}
                for p in (root / "out").rglob("*"):
                    if p.is_file():
                        info = p.stat()
                        allocated[info.st_dev, info.st_ino] = info.st_blocks * 512
                disk = sum(allocated.values())
                peak[:] = [max(peak[0], rss), max(peak[1], disk)]
            except (FileNotFoundError, psutil.NoSuchProcess):
                pass

    monitor_thread = threading.Thread(target=monitor, daemon=True)
    monitor_thread.start()
    try:
        for action, state in [("cancel", "cancelled"), ("pause", "paused")]:
            job = api.start("nas", root=0, path=source.name)
            api.wait(job, state, action)
            assert not (root / "out" / "objects-v2" / api.task / job).exists()
        start = time.monotonic()
        api.call("artifact-jobs/" + job + "/resume", {})
        obj = api.wait(job)["result"]
        received = time.monotonic()
        analysis = api.inspect([obj["id"]])["result"]
        finish = time.monotonic()
        entries = api.call("artifacts?analysis_id=" + analysis["analysis_id"])["items"]
        assert len(entries) == 1 and entries[0]["sha256"] == digest.hexdigest()
        assert entries[0]["size_bytes"] == limit and analysis["complete"]
        with source.open("rb") as f:
            assert hashlib.file_digest(f, "sha256").hexdigest() == obj["sha256"]
        print(
            json.dumps(
                {
                    "source_bytes": source.stat().st_size,
                    "payload_bytes": limit,
                    "receive_s": received - start,
                    "inspect_s": finish - received,
                    "peak_rss_bytes": peak[0],
                    "peak_output_bytes": peak[1],
                    "cleanup": True,
                }
            )
        )
    finally:
        stop.set()
        monitor_thread.join()


def archive(entries):
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as z:
        for name, data in entries:
            z.writestr(name, data)
    return out.getvalue()


def encrypted_archive(root, cmd, *files):
    import pexpect

    pw = secrets.token_hex(12)
    child = pexpect.spawn(
        cmd[0],
        cmd[1:] + list(files),
        cwd=str(root),
        encoding="utf-8",
        timeout=30,
        env={"PATH": os.environ["PATH"], "LANG": "C.UTF-8"},
    )
    try:
        for _ in range(1 if cmd[0] == "7z" else 2):
            child.expect("(?i)(password|verify)[^:]*:")
            child.sendline(pw)
        child.expect(pexpect.EOF)
    except (pexpect.TIMEOUT, pexpect.EOF):
        raise RuntimeError("fixture creator failed") from None
    finally:
        child.close()
    assert child.exitstatus == 0
    return pw


def increment_fixture(root, args):
    from unittest.mock import patch

    import increment3

    source = root / "volumes"
    files = root / "payload"
    dest = root / "results"
    for folder in (source, files, dest):
        folder.mkdir()
    for i in range(202):
        (files / f"{i:03}：小样本＊7／9.dat").write_bytes(os.urandom(1000))
    pw = encrypted_archive(files, ["rar", "a", "-hp", "-m0", "-v80k", str(source / "sample.rar")], ".")
    parts = sorted(source.glob("sample*.rar"))
    assert len(parts) > 1
    credential = source / "password.txt"
    credential.write_text(pw)
    ordered = [credential, *parts]
    raw = b"".join(p.read_bytes() for p in ordered)
    meta = {
        b"piece length": 4096,
        b"pieces": b"".join(hashlib.sha1(raw[i : i + 4096]).digest() for i in range(0, len(raw), 4096)),
        b"files": [{b"path": [p.name.encode()], b"length": p.stat().st_size} for p in ordered],
    }
    fixture = argparse.Namespace(
        local_source=source, ref=None, dest=dest, credential_file=credential, binary=args.binary
    )
    with (
        patch.object(increment3, "metadata", return_value=meta),
        patch.object(increment3, "git", return_value=b"old.rar\n"),
    ):
        result = increment3.analyze(fixture)
    assert len(result["outer_manifest"]) == 202 and result["nested_complete"]
    assert pw not in json.dumps(result) and result["3"]["missing"] == ["old.rar"]
    names = set((dest / "Filelist.candidate.txt").read_text().splitlines())
    assert names == {p.name for p in files.iterdir()} == set(result["2"]["added"])
    for row in result["outer_manifest"]:
        assert hashlib.sha256((files / row["file_name"]).read_bytes()).hexdigest() == row["sha256"]
    print(f"encrypted incremental fixture passed: {len(parts)} volumes, {len(names)} files")


def matrix(api, root, args):
    sample = b"harmless synthetic text"
    for path in ("artifacts", "artifact-jobs", "artifact-nas"):
        try:
            Service(api.base, "invalid").call(path)
        except urllib.error.HTTPError as err:
            assert err.code == 401
        else:
            raise AssertionError("missing admin guard")
    for url in ("http://127.0.0.1/file", "https://example.com/archive?token=private"):
        try:
            api.start("download", url=url)
        except urllib.error.HTTPError as err:
            assert err.code == 400
        else:
            raise AssertionError("accepted an invalid URL")
    src = root / "src"
    (src / "original.zip").write_bytes(archive([("x.dat", sample)]))
    assert api.call("artifact-nas?q=original")["data"]["items"][0]["path"] == "original.zip"
    (src / "symlink.zip").symlink_to(src / "original.zip")
    (src / "hard.zip").hardlink_to(src / "original.zip")
    os.mkfifo(src / "pipe.zip")
    for path in ("symlink.zip", "hard.zip", "pipe.zip", "../test.db", str(src / "original.zip")):
        api.wait(api.start("nas", root=0, path=path), "failed")
    # The streaming route must not inherit the JSON extractor's 50 MiB bound.
    api.upload("stream.bin", bytes(51 << 20))
    nested = archive([("readme.txt", sample), ("patch.xp3", sample)])
    zip_id = api.upload("outer.zip", archive([("inner.zip", nested), ("dir/a.dat", sample)]))
    result = api.inspect([zip_id])["result"]
    assert result["file_count"] == 4 and result["complete"]
    assert api.call("artifacts/" + zip_id)["coverage"]["status"] == "not_scanned"
    for name in ("../a", "/x", "C:/x", "a:b", "CON.exe", "Dir/A.DAT", "ｄｉｒ/a.dat"):
        api.inspect(
            [api.upload("unsafe.zip", archive([("dir/a.dat", sample), (name, sample)]))],
            expected="failed",
        )
    corrupt = nested.replace(sample, b"X" + sample[1:])
    for data in [corrupt, nested[:-10]]:
        api.inspect([api.upload("bad.zip", data)], expected="failed")
    sfx = api.upload("demo.exe", b"MZ" + bytes(126) + nested)
    assert api.inspect([sfx])["result"]["file_count"] == 2
    assert api.call("artifacts/" + sfx)["kind"] == "sfx"
    zlink = zipfile.ZipInfo("link")
    zlink.create_system = 3
    zlink.external_attr = 0o120777 << 16
    api.inspect([api.upload("link.zip", archive([(zlink, b"../target")]))], expected="failed")
    deep = nested
    for _ in range(5):
        deep = archive([("inner.zip", deep)])
    assert not api.inspect([api.upload("deep.zip", deep)])["result"]["complete"]
    bomb = io.BytesIO()
    with zipfile.ZipFile(bomb, "w", zipfile.ZIP_DEFLATED) as z, z.open("zero.dat", "w") as w:
        for _ in range(68):
            w.write(bytes(1 << 20))
    api.inspect([api.upload("ratio.zip", bomb.getvalue())], expected="failed")
    for fmt in ["", "gz", "xz", "bz2", "link", "hard", "fifo"]:
        out = io.BytesIO()
        special = {"link": tarfile.SYMTYPE, "hard": tarfile.LNKTYPE, "fifo": tarfile.FIFOTYPE}
        with tarfile.open(fileobj=out, mode="w:" + ("" if fmt in special else fmt)) as tar:
            info = tarfile.TarInfo("patch.xp3")
            if fmt in special:
                info.type = special[fmt]
                info.linkname = "../bad"
            else:
                info.size = len(sample)
            tar.addfile(info, io.BytesIO(sample))
        api.inspect(
            [api.upload("patch.tar", out.getvalue())],
            expected="failed" if fmt in special else "complete",
        )
    (root / "sample.dat").write_bytes(os.urandom(180000))
    (root / "说明.txt").write_bytes(sample)
    sp.run(["rar", "a", "-m0", "end.rar", "sample.dat"], cwd=root, check=True, stdout=sp.DEVNULL)
    rar = (root / "end.rar").read_bytes()
    assert api.inspect([api.upload("intact.rar", rar)])["result"]["integrity"]
    # UnRAR's end status alone misses truncation after the last regular member.
    for cut in (1, 8, 80):
        broken = api.upload(f"cut-{cut}.rar", rar[:-cut])
        result = api.inspect([broken], expected="failed")
        assert not result["result"]["integrity"]
        assert not (root / "out" / "objects-v2" / api.task / result["id"]).exists()
    changed = rar[:900] + bytes([rar[900] ^ 1]) + rar[901:]
    api.inspect([api.upload("damaged.rar", changed)], expected="failed")
    for cmd, glob in [
        (["rar", "a", "-m0", "-v80k", "a.rar"], "a*.rar"),
        (["7z", "a", "-v80k", "b.7z"], "b.7z.*"),
        (["zip", "-s", "80k", "c.zip"], "c.z*"),
    ]:
        sp.run(cmd + ["sample.dat", "说明.txt"], cwd=root, check=True, stdout=sp.DEVNULL)
        parts = [api.upload(p.name, p.read_bytes()) for p in sorted(root.glob(glob))]
        assert len(parts) > 1
        api.inspect(parts[1:], expected="failed")
        api.inspect(parts[::-1], expected="failed")
        api.inspect([parts[0], parts[-1]], expected="failed")
        assert api.inspect(parts)["result"]["file_count"] == 2
    if args.rar4:
        data = Path(args.rar4).read_bytes()
        assert (
            hashlib.sha256(data).hexdigest()
            == "2c595ee9aaea2c837bd0e11a659b9b62b46251f18ab7b6675748da0fadd34460"
        )
        assert data.startswith(b"Rar!\x1a\x07\0")
        assert api.inspect([api.upload("fixture.rar", data)])["result"]["format"] == "rar4"
        api.inspect([api.upload("cut.rar", data[:-1])], expected="failed")
    for cmd, file in [
        (["rar", "a", "-hp", "secret.rar"], "secret.rar"),
        (["7z", "a", "-p", "-mhe=on", "secret.7z"], "secret.7z"),
        (["zip", "-e", "secret.zip"], "secret.zip"),
    ]:
        pw = encrypted_archive(root, cmd, "sample.dat")
        obj = api.upload(file, (root / file).read_bytes())
        api.inspect([obj], expected="failed")
        api.inspect([obj], secrets.token_hex(8), "failed")
        assert api.inspect([obj], pw)["result"]["complete"]
        if file.endswith(".rar"):
            for cut in (1, 32):
                corrupt = api.upload("encrypted-cut.rar", (root / file).read_bytes()[:-cut])
                api.inspect([corrupt], pw, "failed")
        if file.endswith(".zip"):
            inner = api.upload("nested.zip", archive([("secret.zip", (root / file).read_bytes())]))
            assert not api.inspect([inner])["result"]["complete"]
            assert api.inspect([inner], pw)["result"]["complete"]
        assert all(pw.encode() not in p.read_bytes() for p in root.glob("test.db*"))
    if args.patcher:
        original = b"a" * 10000 + b"old"
        target = original[:-3] + b"updated"
        old = api.upload("old.bin", original, True)
        new = api.upload("new.bin", target, True)
        patch = api.wait(api.start("patch", action="create", target_path=old, patch_path=new))["result"]
        digest = hashlib.sha256(target).hexdigest()
        for wrong in [True, False]:
            job = api.start(
                "patch",
                action="apply",
                target_path=old,
                patch_path=patch["id"],
                expected_sha256="0" * 64 if wrong else digest,
            )
            result = api.wait(job, "failed" if wrong else "complete")
            if wrong:
                assert not (root / "out" / "objects-v2" / api.task / job).exists()
            else:
                assert (root / "out" / result["result"]["path"]).read_bytes() == target
        api.wait(
            api.start("patch", action="apply", target_path=old, patch_path=new, expected_sha256=digest),
            "failed",
        )
    print("synthetic matrix passed")


def restart(root, args):
    with local(root, args) as (api, pid):
        task = api.task
        source = root / "src" / "restart.bin"
        block = os.urandom(1 << 20)
        digest = hashlib.sha256()
        with source.open("wb") as out:
            for _ in range(384):
                out.write(block)
                digest.update(block)
        job = api.start("nas", root=0, path=source.name)
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            state = api.call("artifact-jobs")[0]
            if state["state"] == "running" and state["progress"] > 0:
                os.kill(pid, signal.SIGKILL)
                break
            time.sleep(0.01)
        else:
            raise AssertionError("missed partial write")
    with local(root, args, resume_task=task) as (api, _):
        obj = api.wait(job)["result"]
        assert obj["sha256"] == digest.hexdigest()
        assert api.call("artifacts")["total"] == 1
        assert [p.name for p in (root / "out" / "objects-v2" / task / job).iterdir()] == [obj["id"]]
        print("restart recovered exactly one complete object")


def timeout_cleanup(api, root, pid, args):
    """Suspend our own newly exec'd HDiffPatch process to force a wall-clock deadline."""
    import psutil

    original = os.urandom(8 << 20)
    old = api.upload("old.bin", original, True)
    new = api.upload("new.bin", original[::-1], True)
    job = api.start("patch", action="create", target_path=old, patch_path=new)
    parent = psutil.Process(pid)
    deadline = time.monotonic() + 1
    while time.monotonic() < deadline:
        try:
            child = next(
                (c for c in parent.children() if c.exe() == str(Path(args.patcher).resolve())), None
            )
            if child:
                child.suspend()
                break
        except psutil.NoSuchProcess:
            pass
    else:
        raise AssertionError("missed process start")
    try:
        result = api.wait(job, "failed")
        assert "超时" in result["error"] and not (root / "out" / "objects-v2" / api.task / job).exists()
        assert not psutil.wait_procs([child], timeout=2)[1]
        print("real tool timeout and process cleanup passed")
    finally:
        if child.is_running():
            child.kill()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/release/vn-patch-auto")
    parser.add_argument("--patcher")
    parser.add_argument("--rar4")
    parser.add_argument("--seconds", type=int, default=1800)
    parser.add_argument("--big", action="store_true")
    parser.add_argument("--restart", action="store_true")
    parser.add_argument("--increment-fixture", action="store_true")
    parser.add_argument(
        "--public-rar4",
        action="store_true",
        help="explicit network test against the fixed public RAR4 fixture",
    )
    parser.add_argument("--patch-timeout", action="store_true")
    args = parser.parse_args()
    if args.patch_timeout:
        if not args.patcher:
            parser.error("--patch-timeout requires --patcher")
        args.seconds = 3
    with tempfile.TemporaryDirectory(dir=Path("target").resolve()) as temp:
        root = Path(temp)
        if args.increment_fixture:
            increment_fixture(root, args)
            raise SystemExit(0)
        if args.restart:
            restart(root, args)
            raise SystemExit(0)
        with local(root, args) as (api, pid):
            if args.public_rar4:
                url = "https://raw.githubusercontent.com/ttys3/unrar.rs/e9c3101e412a472783c4f44ac4defcf98a0b35b3/data/version.rar"
                obj = api.wait(api.start("download", url=url))["result"]
                assert (
                    obj["sha256"] == "2c595ee9aaea2c837bd0e11a659b9b62b46251f18ab7b6675748da0fadd34460"
                )
                assert api.inspect([obj["id"]])["result"]["format"] == "rar4"
            elif args.patch_timeout:
                timeout_cleanup(api, root, pid, args)
            elif args.big:
                big(api, root, pid)
            else:
                matrix(api, root, args)
