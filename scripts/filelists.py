#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""清单批量导入客户端和独立的固定快照验收程序。仅使用 Python 标准库。"""
import argparse
import collections
from contextlib import contextmanager
import csv
import json
import os
from pathlib import Path
import re
import secrets
import socket
import sqlite3
import subprocess
import tempfile
import time
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
SNAPSHOT = 'bfd388fd0f736bb4fcc8a0471b7d582eba7d780d'
REPO = 'https://github.com/GalGame-Work/vn_patch.git'


def lists(paths):
    for path in paths:
        files = sorted(path.rglob('Filelist.txt')) if path.is_dir() else [path]
        for file in files:
            if not file.is_file() or file.is_symlink():
                raise ValueError(f'无效的清单文件 {file}')
            relative = file.relative_to(path) if path.is_dir() else Path(file.parent.name, file.name)
            yield dict(source=relative.as_posix(), batch=file.resolve().parent.name,
                       content=file.read_bytes().decode('utf-8'))


def send(origin, token, inputs, dry):
    body = json.dumps(dict(dry_run=dry, lists=inputs), ensure_ascii=False).encode()
    request = urllib.request.Request(origin.rstrip('/') + '/api/history/import', body,
                                     {'Authorization': 'Bearer ' + token, 'Content-Type': 'application/json'})
    with urllib.request.urlopen(request, timeout=180) as response:
        return json.load(response)


def export(result, filename):
    if filename:
        with filename.open('w', encoding='utf-8', newline='') as output:
            tsv = filename.suffix.lower() == '.tsv'
            if tsv:
                writer = csv.writer(output, delimiter='\t', lineterminator='\n')
                writer.writerow(['来源', '行号', '解析状态', '纯文件名', '异常原因'])
            for batch in result['lists']:
                for entry in batch['issues']:
                    if tsv:
                        status = {'partial': '部分解析', 'unparsed': '无法解析'}[entry['status']]
                        writer.writerow([batch['source'], entry['line_no'], status, entry['file_name'],
                                         '、'.join(entry['fields']['issues'])])
                    else:
                        print(json.dumps(dict(source=batch['source'], batch=batch['batch'], **entry),
                                         ensure_ascii=False), file=output)
    compact = {k: v for k, v in result.items() if k != 'lists'}
    compact['batches'] = [{k: v for k, v in b.items() if k not in ('issues', 'sample')} for b in result['lists']]
    print(json.dumps(compact, ensure_ascii=False, indent=2))


def snapshot(directory, local):
    repo = local or directory / 'ref'
    if local is None:
        subprocess.run(['git', 'init', '-q', repo], check=True)
        subprocess.run(['git', '-C', repo, 'fetch', '--depth=1', '--filter=blob:none', REPO, SNAPSHOT], check=True)
    def git(*args):
        return subprocess.check_output(['git', '-C', repo, *args])
    paths = git('ls-tree', '-rz', '--name-only', SNAPSHOT).decode().split('\0')
    for path in sorted(p for p in paths if p.endswith('/Filelist.txt')):
        yield dict(source=path, batch=Path(path).parent.name,
                   content=git('show', SNAPSHOT + ':' + path).decode())


@contextmanager
def isolated_server(directory, binary):
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    token = secrets.token_hex(32)
    db = directory / 'verify.db'
    origin = f'http://127.0.0.1:{port}'
    env = dict(HOST='127.0.0.1', PORT=str(port), ADMIN_TOKEN=token, DATABASE_URL='sqlite:' + str(db), RUST_LOG='error')
    server = subprocess.Popen([binary.resolve()], cwd=directory, env=env)
    try:
        deadline = time.monotonic() + 30
        while True:
            try:
                with urllib.request.urlopen(origin + '/api/health', timeout=2) as response:
                    if json.load(response)['service'] != 'vn_patch_auto':
                        raise RuntimeError('隔离服务就绪检查失败，端口返回了其他服务')
                    break
            except OSError:
                if server.poll() is not None or time.monotonic() >= deadline:
                    raise
                time.sleep(0.05)  # 仅等待隔离 HTTP 服务就绪
        yield origin, token, db
    finally:
        server.terminate()
        server.wait(timeout=10)


def verify(directory, args):
    if not __debug__:
        raise RuntimeError('验收依赖断言，请关闭 Python 优化模式')
    inputs = list(snapshot(directory, args.ref))
    if not inputs:
        raise ValueError('快照中未找到清单')
    lines = [line for item in inputs for line in item['content'].splitlines() if line.strip()]
    names = [re.split(r'[/\\]', line)[-1] for line in lines if line.lower().endswith(('.rar', '.zip', '.7z'))]
    unique = set(names)
    with isolated_server(directory, args.binary) as (origin, token, db):
        with sqlite3.connect(db) as conn:
            def counts():
                return {name: conn.execute(f'SELECT count(*) FROM {name}').fetchone()[0] for name in
                        ('history_lists', 'history_entries', 'history_works', 'works', 'patch_projects',
                         'patch_versions', 'archives', 'telegram_publications', 'agent_tasks')}
            before = list(conn.iterdump())
            preview = send(origin, token, inputs, True)
            assert list(conn.iterdump()) == before and preview['inserted'] == 0
            first = send(origin, token, inputs, False)
            assert first['inserted'] == len(lines) == first['stats']['records']
            assert preview['stats'] == first['stats'] and first['stats']['archives'] == len(names)
            stats = first['unique_names']
            assert stats['records'] == len(unique)
            assert stats['formats'] == collections.Counter(Path(name).suffix[1:].lower() for name in unique)
            # 整个方括号字段须为作品 ID 列表，组名后的 &V1.0 是版本号。
            ids = [field.split('&') for name in unique
                   for field in re.findall(r'\[(v[0-9]+(?:&[vV][0-9]+)*)\]', name)]
            assert stats['single_id'] == sum(len(x) == 1 for x in ids)
            assert stats['multiple_ids'] == sum(len(x) > 1 for x in ids)
            assert first['distinct_vndb_ids'] == len({v.lower() for group in ids for v in group})
            assert stats['volumes'] == sum(bool(re.search(r'(?i)\.part\d+\.', name)) for name in unique)
            after = counts()
            assert after['history_lists'] == len(inputs) and after['history_entries'] == len(lines)
            assert not any(n for k, n in after.items() if not k.startswith('history_'))
            originals = [(item['source'], i, line) for item in inputs
                         for i, line in enumerate(item['content'].splitlines(), 1) if line.strip()]
            assert originals == conn.execute('''SELECT l.source,e.line_no,e.raw_line FROM history_entries e
                JOIN history_lists l ON e.list_id=l.id ORDER BY e.id''').fetchall()
            rows = conn.execute('''SELECT e.file_name, e.volume_no, e.volume_set,
                (SELECT group_concat(vndb_id) FROM history_works WHERE entry_id=e.id)
                FROM history_entries e WHERE e.format IN ('rar','zip','7z') ORDER BY e.id''').fetchall()
            assert [row[0] for row in rows] == names
            id_counts = collections.Counter()
            for name, volume, group, saved in rows:
                field = re.search(r'\[(v[0-9]+(?:&[vV][0-9]+)*)\]', name)
                assert set(saved.split(',') if saved else []) == (set(field[1].lower().split('&')) if field else set())
                id_counts[len(field[1].split('&')) if field else 0] += 1
                part = re.search(r'(?i)\.part(\d+)\.', name)
                assert volume == (int(part[1]) if part else None)
                assert group == (name.replace(part[0], '.') if part else None)
            assert first['volume_sets'] == len({row[2] for row in rows if row[2]})
            assert first['stats']['single_id'] == id_counts[1]
            assert first['stats']['multiple_ids'] == sum(n for size, n in id_counts.items() if size > 1)
            assert after['history_works'] == sum(size * n for size, n in id_counts.items())
            assert first['stats']['volumes'] == sum(row[1] is not None for row in rows)
            assert first['stats']['statuses'] == dict(conn.execute('SELECT status,count(*) FROM history_entries GROUP BY status'))
            assert stats['statuses'] == dict(conn.execute('''SELECT status,count(DISTINCT file_name)
                FROM history_entries WHERE format IN ('rar','zip','7z') GROUP BY status'''))
            issues = [entry for batch in first['lists'] for entry in batch['issues']]
            assert len(issues) == sum(first['stats']['statuses'].get(k, 0) for k in ('partial', 'unparsed'))
            reasons = collections.Counter(reason.split('（', 1)[0] for row in issues for reason in row['fields']['issues'])
            print('异常行数', len(issues), '原因分布', dict(reasons.most_common()))
            duplicate_groups = collections.Counter(collections.Counter(names).values())
            print('文件名出现次数分布', dict(sorted(duplicate_groups.items())))
            dump = list(conn.iterdump())
            repeat = send(origin, token, inputs, False)
            assert repeat['inserted'] == 0 and dump == list(conn.iterdump())
            assert conn.execute('PRAGMA foreign_key_check').fetchall() == []
            assert conn.execute('PRAGMA integrity_check').fetchall() == [('ok',)]
            print('快照', SNAPSHOT, '首次导入', after, '重导新增', repeat['inserted'])
            export(first, args.issues)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('paths', type=Path, nargs='*')
    parser.add_argument('--origin', default='http://127.0.0.1:8080')
    parser.add_argument('--apply', action='store_true', help='写入指定服务，默认仅预览')
    parser.add_argument('--issues', type=Path, help='导出异常 JSONL，扩展名 .tsv 时导出中文表格')
    parser.add_argument('--verify', action='store_true', help='使用临时数据库验证固定快照')
    parser.add_argument('--ref', type=Path, help='已有参考仓库，按提交读取 Git 对象')
    parser.add_argument('--binary', type=Path, default=ROOT / 'target/debug/vn-patch-auto')
    args = parser.parse_args()
    if args.verify:
        with tempfile.TemporaryDirectory() as directory:
            verify(Path(directory), args)
    else:
        if not args.paths:
            parser.error('请指定清单文件或目录')
        export(send(args.origin, os.environ['ADMIN_TOKEN'], list(lists(args.paths)), not args.apply), args.issues)


if __name__ == '__main__':
    main()
