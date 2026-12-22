# SPDX-License-Identifier: MPL-2.0
"""Compare the same Telegram review rows in two disposable, offline history databases."""

import argparse
import collections
import csv
import hashlib
import json
import os
import subprocess
import tempfile
from pathlib import Path

import increment3
from verify_phase2 import local


def historical_lists(repo):
    lists = []
    for n in range(7):
        batch = f"VN合集归档增量{n}" if n else "VN视觉小说汉化补丁遗产归档"
        path = batch + "/Filelist.txt"
        if n in (2, 3):
            data = increment3.git(repo, n, "Filelist.txt")
        else:
            data = subprocess.check_output(
                ["git", "-C", repo, "cat-file", "blob", f"{increment3.REF}:{path}"],
                env={
                    **os.environ,
                    "GIT_NO_REPLACE_OBJECTS": "1",
                    "GIT_NO_LAZY_FETCH": "1",
                    "GIT_ALLOW_PROTOCOL": "",
                },
            )
        lists.append({"source": path, "batch": batch, "content": data.decode("utf-8-sig")})
    return lists


def replay(args, lists, messages):
    # Empty .env, no provider credentials, only the loopback admin API. Never submit a link decision.
    with tempfile.TemporaryDirectory() as tmp, local(Path(tmp), args) as (api, _):
        if api.call("artifacts")["scanner"]:
            raise ValueError("unexpected scanner configuration")
        summary = api.call("history/import", {"lists": lists, "dry_run": False})
        imported = api.call(
            "import/telegram", {"channel": "@offline_review", "export": {"messages": messages}}
        )
        if imported["published_to_channel"] or imported["imported"] != len(messages):
            raise ValueError("unexpected history import result")
        records = {}
        for offset in range(0, len(messages), 30):
            page = api.call(f"history/telegram?offset={offset}&limit=30")
            for row in page["items"]:
                if row["event_id"] or row["entry_id"] is not None:
                    raise ValueError("unexpected link decision")
                match = row["analysis"]
                records[int(row["external_id"])] = {
                    "status": match["status"],
                    "total": match["total"],
                    "candidates": [
                        {k: c[k] for k in ("line_no", "source", "score", "reasons")}
                        for c in match["candidates"]
                    ],
                }
        if len(records) != len(messages):
            raise ValueError("incomplete replay")
        stats = {key: summary[key] for key in ("stats", "unique_names", "distinct_vndb_ids")}
        stats["review"] = collections.Counter(row["status"] for row in records.values())
        return stats, records


def compare(args):
    lists = historical_lists(args.ref)
    review = Path(__file__).resolve().parents[1] / "docs/TELEGRAM_REVIEW.tsv"
    with review.open(encoding="utf8", newline="") as src:
        rows = list(csv.DictReader(src, delimiter="\t"))
    messages = [
        {
            "id": increment3.post_number(row),
            "date": row["原始日期"],
            "text": row["正文首行"],
            "file_name": row["附件名"],
        }
        for row in rows
    ]
    between = {
        increment3.post_number(row)
        for row in rows
        if row["状态"] == "无法匹配" and 2150 < increment3.post_number(row) < 2276
    }
    if args.candidate.stat().st_size > 8 << 20:
        raise ValueError("candidate too large")
    data = args.candidate.read_bytes()
    candidate = data.decode("utf-8-sig")
    if not candidate.strip() or "\0" in candidate:
        raise ValueError("invalid candidate")
    old, before = replay(args, lists, messages)
    batch = lists[3]["batch"]
    lists[3] = {"batch": batch, "source": batch + "/Filelist.candidate.txt", "content": candidate}
    new, after = replay(args, lists, messages)
    return {
        "scope": "Review table only. First lines and attachment metadata. No decisions.",
        "snapshot": increment3.REF,
        "candidate_sha256": hashlib.sha256(data).hexdigest(),
        "review_sha256": hashlib.sha256(review.read_bytes()).hexdigest(),
        "historical": old,
        "candidate": new,
        "between_torrents": {
            "before": collections.Counter(before[n]["status"] for n in between),
            "after": collections.Counter(after[n]["status"] for n in between),
        },
        "changed_or_between": [
            {"post": n, "before": before[n], "after": after[n]}
            for n in sorted(before)
            if before[n] != after[n] or n in between
        ],
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ref", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--binary", default="target/release/vn-patch-auto")
    parser.set_defaults(seconds=60, patcher=None)
    args = parser.parse_args()
    os.umask(0o077)
    result = compare(args)
    with args.output.open("x", encoding="utf8") as dest:
        json.dump(result, dest, indent=2, ensure_ascii=False)
        dest.write("\n")
    print(json.dumps(result["between_torrents"]))
