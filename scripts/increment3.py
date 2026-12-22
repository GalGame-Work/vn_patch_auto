# SPDX-License-Identifier: MPL-2.0
"""Read only the pinned manifests and torrent, never contact trackers or peers."""

import argparse
import base64
import collections
import csv
import hashlib
import json
import os
import re
import stat
import subprocess
import tempfile
import unicodedata
from pathlib import Path

REF = "bfd388fd0f736bb4fcc8a0471b7d582eba7d780d"
LIST_HASH = "4dd67053e4293ea121917aa3b52c2aad9b15cbdd5fec842bf21cde7cc43d0a1f"
PINNED = {
    (2, "Filelist.txt"): LIST_HASH,
    (3, "Filelist.txt"): LIST_HASH,
    (2, "VN合集归档增量2.torrent"): "a3976e942dffab982811c112b861f3a796d69f56568b739a8ee7a3d2d9f6e2c9",
    (3, "VN合集归档增量3.torrent"): "e7a15342184d24d29bbf68fc1aaf353927b8d397050a5b300691d4920354d93c",
}


def bdecode(raw):
    pos = 0

    def take(depth):
        nonlocal pos
        if depth > 16:
            raise ValueError("invalid torrent")
        tag = raw[pos : pos + 1]
        if tag in (b"l", b"d"):
            pos += 1
            items = []
            while raw[pos : pos + 1] != b"e":
                items.append(take(depth + 1))
            pos += 1
            return dict(zip(items[::2], items[1::2], strict=True)) if tag == b"d" else items
        if tag == b"i":
            end = raw.index(b"e", pos)
            num = int(raw[pos + 1 : end])
            pos = end + 1
            return num
        end = raw.index(b":", pos)
        length = int(raw[pos:end])
        if length < 0:
            raise ValueError("invalid length")
        pos = end + 1 + length
        return raw[end + 1 : pos]

    result = take(0)
    if pos != len(raw):
        raise ValueError("trailing data")
    return result


def git(ref, n, name):
    path = f"VN合集归档增量{n}/{name}"
    if isinstance(ref, dict):
        raw = base64.b64decode(ref[path], validate=True)
    else:
        raw = subprocess.check_output(
            ["git", "-C", ref, "cat-file", "blob", f"{REF}:{path}"],
            env={
                **os.environ,
                "GIT_NO_LAZY_FETCH": "1",
                "GIT_NO_REPLACE_OBJECTS": "1",
                "GIT_ALLOW_PROTOCOL": "",
            },
        )
    if hashlib.sha256(raw).hexdigest() != PINNED[n, name]:
        raise ValueError("metadata differs from pinned snapshot")
    return raw


def metadata(ref, n):
    return bdecode(git(ref, n, f"VN合集归档增量{n}.torrent"))[b"info"]


def verify(ref, source):
    info = metadata(ref, 3)
    block = info[b"piece length"]
    count = pending = 0
    piece = hashlib.sha1()
    files = []
    for item in info[b"files"]:
        (name,) = item[b"path"]
        name = name.decode()
        if Path(name).name != name or name in (".", ".."):
            raise ValueError("invalid name")
        digest = hashlib.sha256()
        size = 0
        with os.fdopen(os.open(source / name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as src:
            meta = os.fstat(src.fileno())
            if not stat.S_ISREG(meta.st_mode):
                raise ValueError("not regular file")
            if meta.st_size != item[b"length"]:
                raise ValueError("length mismatch")
            while chunk := src.read(min(block - pending, 1024 * 1024)):
                size += len(chunk)
                piece.update(chunk)
                pending += len(chunk)
                digest.update(chunk)
                if pending == block:
                    if piece.digest() != info[b"pieces"][count * 20 : count * 20 + 20]:
                        raise ValueError(f"piece mismatch {count}")
                    count += 1
                    pending = 0
                    piece = hashlib.sha1()
            if size != item[b"length"]:
                raise ValueError("length mismatch")
        if name.endswith(".rar"):
            files.append({"name": name, "size": size, "sha256": digest.hexdigest()})
    if (piece.digest() if pending else b"") != info[b"pieces"][count * 20 :]:
        raise ValueError("last piece mismatch")
    proof = {"pieces": count + bool(pending), "piece_length": block, "files": files}
    return proof


def stem(name):
    name = unicodedata.normalize("NFKC", name).casefold()
    return re.sub(r"(?:\.part[0-9]+)?\.(?:rar|zip|7z)$", "", name)


def work_ids(value):
    fields = re.findall(r"\[(v[0-9]+(?:&v[0-9]+)*)\]", unicodedata.normalize("NFKC", value))
    return {key for field in fields for key in field.split("&")}


def post_number(row):
    # Public links can repeat a supplied credential. Only the message number is needed.
    return int(row["原帖"].rsplit("/", 1)[-1])


def check_export(report, candidate, secret):
    if secret in candidate or secret in json.dumps(report, ensure_ascii=False, indent=2):
        raise ValueError("credential in output, refusing to export")


def compare(ref, measured=None):
    report = {"snapshot": REF, "status": "metadata_only" if measured is None else "candidate_only"}
    lists = {}
    for n in (2, 3):
        raw = git(ref, n, "Filelist.txt")
        lists[n] = raw.decode("utf-8-sig").splitlines()
        info = metadata(ref, n)
        entry = {
            "filelist_sha256": hashlib.sha256(raw).hexdigest(),
            "lines": len(lists[n]),
            "archives": sum(x.endswith((".rar", ".zip", ".7z")) for x in lists[n]),
            "torrent_files": [
                {"name": x[b"path"][0].decode(), "bytes": x[b"length"]} for x in info[b"files"]
            ],
            "pieces": len(info[b"pieces"]) // 20,
            "piece_size": info[b"piece length"],
        }
        if measured is not None:
            source = collections.Counter(x.replace("\\", "/") for x in lists[n])
            actual = collections.Counter(measured)
            entry.update(
                missing=list((source - actual).elements()),
                added=list((actual - source).elements()),
                shared=list((actual & source).elements()),
            )
        report[str(n)] = entry
    report["identical_lists"] = report["2"]["filelist_sha256"] == report["3"]["filelist_sha256"]
    with (Path(__file__).resolve().parents[1] / "docs/TELEGRAM_REVIEW.tsv").open(encoding="utf8") as src:
        rows = list(csv.DictReader(src, delimiter="\t"))
    report["reviewed_rows"] = len(rows)
    report["between_torrents"] = [
        post_number(r) for r in rows if r["状态"] == "无法匹配" and 2150 < post_number(r) < 2276
    ]
    for tag, names in [("historical", lists[3]), ("measured", measured)]:
        if names is None:
            continue
        hits = []
        for r in rows:
            keys = {stem(r[k]) for k in ("附件名", "正文首行") if r[k]}
            aligned = [x for x in names if stem(x.replace("\\", "/").split("/")[-1]) in keys]
            ids = work_ids(r["正文首行"])
            related = [x for x in names if ids.intersection(work_ids(x))]
            if aligned or related:
                hits.append(
                    {
                        "post": post_number(r),
                        "status": r["状态"],
                        "name_candidates": aligned,
                        "id_candidates": related,
                    }
                )
        report[tag + "_review_candidates"] = hits
    return report


def analyze(args):
    # Only run on the machine holding local copies. Never enumerate unrelated files.
    from verify_phase2 import local

    source = args.local_source.resolve(strict=True)
    if source == args.dest.resolve() or source in args.dest.resolve().parents:
        raise ValueError("use a separate local output directory")
    if subprocess.check_output(
        ["findmnt", "-n", "-o", "FSTYPE", "-T", source], text=True
    ).strip() not in {"ext4", "xfs", "btrfs", "zfs", "tmpfs", "f2fs", "ext3", "ntfs3"}:
        raise ValueError("only local storage is supported")
    proof = verify(args.ref, source)
    with tempfile.TemporaryDirectory(dir=args.dest.resolve()) as tmp:
        root = Path(tmp)
        args.patcher = None
        args.seconds = 7200
        with local(root, args, source) as (api, _):
            ids = []
            for item in proof["files"]:
                obj = api.wait(api.start("nas", root=0, path=item["name"]))["result"]
                if obj["sha256"] != item["sha256"]:
                    raise ValueError("volume changed")
                ids.append(obj["id"])
            with os.fdopen(
                os.open(args.credential_file, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb"
            ) as f:
                if not stat.S_ISREG(os.fstat(f.fileno()).st_mode):
                    raise ValueError("invalid credential source")
                if os.fstat(f.fileno()).st_size > 1024:
                    raise ValueError("credential too long")
                secret = f.read(1025).decode("utf-8-sig").rstrip("\r\n")
            secret = re.sub(r"^(?:password|密码|解压密码)\s*[:：]\s*", "", secret, flags=re.IGNORECASE)
            if not secret or any(c in secret for c in "\r\n\0") or len(secret.encode()) > 1024:
                raise ValueError("expected a single explicitly supplied credential")
            analysis = api.inspect(ids, secret)["result"]
            if not analysis["integrity"] or not analysis["readable"]:
                raise ValueError("outer integrity could not be verified")
            measured = []
            parents = {}
            outer_ids = []
            count = 0
            for offset in range(0, analysis["entry_count"], 200):
                page = api.call(
                    f"artifacts?analysis_id={analysis['analysis_id']}&offset={offset}&limit=200"
                )
                count += len(page["items"])
                for o in page["items"]:
                    parents[o["id"]] = o["parent_id"]
                    if o["depth"] == 1 and o["sha256"]:
                        measured.append({k: o[k] for k in ("file_name", "size_bytes", "sha256", "kind")})
                        outer_ids.append(o["id"])
            if not measured or count != analysis["entry_count"] or len(parents) != count:
                raise ValueError("incomplete manifest")
            measured.reverse()
            names = [o["file_name"] for o in measured]
            line_numbers = {key: n for n, key in enumerate(reversed(outer_ids), 1)}
            warnings = []
            for text in analysis["warnings"]:
                # Replace ephemeral object IDs with stable references to candidate lines.
                key = next((p.rstrip(":") for p in text.split() if p.rstrip(":") in parents), None)
                parent = key
                while parent in parents and parent not in line_numbers:
                    parent = parents[parent]
                warnings.append(
                    {
                        "line": line_numbers.get(parent),
                        "reason": text.replace(key, "").strip(": ") if key else text,
                    }
                )
            report = compare(args.ref, names)
            report.update(
                proof=proof,
                outer_manifest=measured,
                nested_complete=analysis["complete"],
                outer_integrity=analysis["integrity"],
                measured_entries=count,
                warnings=warnings,
                unresolved=analysis["risk_summary"]["unresolved"],
                file_count=analysis["file_count"],
                types=analysis["types"],
                active_files=analysis["active_files"],
                expanded_bytes=analysis["bytes"],
                format=analysis["format"],
                fingerprint=analysis["fingerprint"],
            )
            candidate = "\n".join(names) + "\n"
            check_export(report, candidate, secret)
            (args.dest / "Filelist.candidate.txt").write_text(candidate, encoding="utf8")
    return report


def make_kit(args):
    """Bundle just the four pinned blobs, local executable, review fields and instructions."""
    import shutil
    import tarfile

    project = Path(__file__).resolve().parents[1]
    snapshot = {
        f"VN合集归档增量{n}/{name}": base64.b64encode(git(args.ref, n, name)).decode("ascii")
        for n, name in PINNED
    }
    with tempfile.TemporaryDirectory(dir=args.dest) as tmp:
        root = Path(tmp)
        for folder in ("target/release", "scripts", "docs"):
            (root / folder).mkdir(parents=True)
        for name in (
            "LICENSE",
            "scripts/increment3.py",
            "scripts/verify_phase2.py",
            "docs/INCREMENT3.md",
            "docs/ARCHIVE_ANALYSIS.md",
            "docs/DEPLOYMENT.md",
            "docs/SECURITY_SCANNING.md",
            "docs/API.md",
        ):
            shutil.copyfile(project / name, root / name)
        shutil.copyfile(args.binary, root / "target/release/vn-patch-auto")
        (root / "target/release/vn-patch-auto").chmod(0o700)
        (root / "snapshot.json").write_text(json.dumps(snapshot), encoding="utf8")
        review = Path("docs/TELEGRAM_REVIEW.tsv")
        with (
            (project / review).open(encoding="utf8", newline="") as src,
            (root / review).open("w", encoding="utf8", newline="") as out,
        ):
            fields = ["原帖", "状态", "附件名", "正文首行"]
            writer = csv.DictWriter(out, delimiter="\t", fieldnames=fields, extrasaction="ignore")
            writer.writeheader()
            writer.writerows(csv.DictReader(src, delimiter="\t"))
        sums = [
            f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.relative_to(root)}\n"
            for p in sorted(root.rglob("*"))
            if p.is_file()
        ]
        (root / "SHA256SUMS").write_text("".join(sums), encoding="utf8")

        def anonymize(info):
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            return info

        with tarfile.open(args.dest / "increment3-offline.tar.gz", "x:gz") as archive:
            archive.add(root, arcname="increment3-offline", filter=anonymize)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--ref", type=Path)
    source.add_argument(
        "--snapshot", type=Path, help="use the four digest-pinned metadata blobs offline"
    )
    parser.add_argument(
        "--make-kit",
        action="store_true",
        help="include a portable verification kit with the metadata report",
    )
    parser.add_argument(
        "--local-source", type=Path, help="opt in to full local verification, never use a network mount"
    )
    parser.add_argument("--credential-file", type=Path)
    parser.add_argument("--binary", default="target/release/vn-patch-auto")
    parser.add_argument("--dest", required=True, type=Path)
    args = parser.parse_args()
    if args.make_kit and (args.local_source or args.snapshot):
        parser.error("kit generation only accepts the pinned repository and no samples")
    if args.snapshot:
        if args.snapshot.stat().st_size > 150000:
            parser.error("snapshot too large")
        args.ref = json.loads(args.snapshot.read_text(encoding="utf8"))
        if not isinstance(args.ref, dict):
            parser.error("invalid snapshot")
        for n, name in PINNED:
            git(args.ref, n, name)
    if bool(args.local_source) != bool(args.credential_file):
        parser.error("full verification needs local volumes and an explicit credential file")
    os.umask(0o077)
    if args.local_source and (
        args.local_source.resolve() == args.dest.resolve()
        or args.local_source.resolve() in args.dest.resolve().parents
    ):
        parser.error("output must be outside source")
    args.dest = args.dest.resolve()
    args.dest.mkdir(mode=0o700, parents=True, exist_ok=False)
    result = analyze(args) if args.local_source else compare(args.ref)
    if args.make_kit:
        make_kit(args)
    (args.dest / "difference.json").write_text(
        json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf8"
    )
    print(result["status"], result["reviewed_rows"], len(result["between_torrents"]))
