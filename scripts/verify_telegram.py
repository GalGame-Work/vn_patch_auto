#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""在临时库重放频道导出与固定清单，核对重复导入和每条消息的候选。"""
import argparse
from collections import Counter, defaultdict
from contextlib import closing
import csv
import json
from pathlib import Path
import re
import sqlite3
import tempfile
import urllib.parse
import urllib.request

import filelists
from telegram_html import convert


def verify(args, directory, export):
    inputs = list(filelists.snapshot(directory, args.ref))
    original = {str(m['id']): m for m in export['messages'] if m.get('type', 'message') == 'message'}
    if not original or len(original) != sum(m.get('type', 'message') == 'message' for m in export['messages']):
        raise ValueError('验收需要至少一条普通消息，且导出中的消息编号不得重复')
    body = json.dumps({'channel': args.channel, 'export': export}, ensure_ascii=False).encode()
    with filelists.isolated_server(directory, args.binary) as (origin, token, db), closing(sqlite3.connect(db)) as conn:
        def request(path, payload=None):
            req = urllib.request.Request(origin + '/api/' + path, payload, headers={
                'Authorization': 'Bearer ' + token, 'Content-Type': 'application/json'})
            with urllib.request.urlopen(req, timeout=180) as response:
                return json.load(response)

        lists = filelists.send(origin, token, inputs, False)
        assert lists['inserted'] == sum(bool(line.strip()) for item in inputs for line in item['content'].splitlines()) > 0
        first = request('import/telegram', body)
        assert first['imported'] == len(original) and not first['published_to_channel']
        assert first['skipped'] + first['imported'] == len(export['messages'])
        dump = list(conn.iterdump())
        repeat = request('import/telegram', body)
        assert repeat['imported'] == 0 and repeat['skipped'] == len(export['messages'])
        assert not repeat['published_to_channel'] and dump == list(conn.iterdump())
        print('清单行', lists['inserted'], '消息', first, '重导', repeat, flush=True)
        rows = conn.execute('''SELECT e.external_id,h.raw_json,h.original_date FROM telegram_history h
            JOIN evidence e ON e.id=h.evidence_id''').fetchall()
        assert len(rows) == len(original)
        for key, raw, date in rows:
            assert json.loads(raw) == original[key] and date == (original[key].get('date') or None)
        results = []
        while len(results) < len(original):
            data = request(f'history/telegram?limit=30&offset={len(results)}')
            assert data['total'] == len(original) and data['items']
            results.extend(data['items'])
        assert len(results) == len(original) and {r['external_id'] for r in results} == original.keys()
        for result in results:
            key = result['external_id']
            message = original[key]
            parts = message.get('text', '')
            expected_text = parts if isinstance(parts, str) else ''.join(
                part if isinstance(part, str) else part.get('text', '') for part in parts)
            assert result['text'] == expected_text and result['attachment_name'] == message.get('file_name')
            assert result['reply_to_message_id'] == message.get('reply_to_message_id')
            assert result['url'] == f"https://t.me/{args.channel.lstrip('@').lower()}/{key}"
            assert result['entry_id'] is None and result['event_id'] == 0
            analysis = result['analysis']
            assert analysis['status'] in ('clear', 'candidate', 'unmatched')
            assert (analysis['status'] == 'unmatched') == (analysis['total'] == 0)
            assert len(analysis['candidates']) == min(analysis['total'], 20)
        # 只改变隔离库中的副本。分别模拟纯附件元数据修订和消息正文修订，检查旧证据仍可回读。
        sample = next((m for m in results if m['attachment_name']), results[0])
        key = sample['external_id']
        edited = dict(original[key], file_name='revision-check.rar')
        assert edited != original[key]
        for step in (1, 2):
            if step == 2:
                edited['text'] = sample['text'] + '\n隔离库修订测试'
            patch = json.dumps({'channel': args.channel, 'export': {'messages': [edited]}}).encode()
            assert request('import/telegram', patch)['imported'] == 1
            assert request('import/telegram', patch)['imported'] == 0
            current = request('history/telegram?' + urllib.parse.urlencode({'q': edited['file_name']}))
            assert current['total'] == 1 and current['items'][0]['external_id'] == key
            assert current['items'][0]['id'] != sample['id'] and current['items'][0]['event_id'] == 0
            assert current['items'][0]['text'] == (sample['text'] if step == 1 else edited['text'])
        versions = conn.execute('''SELECT revision,raw_json FROM telegram_history
            WHERE evidence_id=? ORDER BY id''', (sample['evidence_id'],)).fetchall()
        assert [row[0] for row in versions] == [1, 1, 2]
        assert json.loads(versions[0][1]) == original[key] and json.loads(versions[-1][1]) == edited
        print('隔离修订测试通过', sample['url'], '历史版本 3，正文修订 2')
        for table in ('history_link_events', 'agent_tasks', 'agent_reviews', 'works', 'patch_projects',
                      'patch_versions', 'archives', 'telegram_publications'):
            assert conn.execute(f'SELECT count(*) FROM {table}').fetchone() == (0,), table
        assert conn.execute('PRAGMA integrity_check').fetchall() == [('ok',)]
        assert not conn.execute('PRAGMA foreign_key_check').fetchall()
    results.sort(key=lambda row: int(row['external_id']))
    report(args.output, results, original, inputs)


def report(output, results, original, inputs):
    # 与 Rust 匹配器独立的对照口径。仅比较原始首行和清单纯文件名去掉容器与卷号后的文本。
    stems = defaultdict(list)
    for item in inputs:
        for n, line in enumerate(item['content'].splitlines(), 1):
            name = re.split(r'[/\\]', line)[-1]
            stem = re.sub(r'(?i)(?:\.part\d+)?\.(?:rar|zip|7z)$', '', name)
            if stem != name:
                stems[stem].append((item['source'], n))
    totals = defaultdict(Counter)
    labels = {'clear': '明确匹配', 'candidate': '候选匹配', 'unmatched': '无法匹配'}
    output.mkdir(parents=True, exist_ok=True)
    with (output / 'matches.jsonl').open('w', encoding='utf-8') as raw, \
         (output / 'matches.tsv').open('w', encoding='utf-8', newline='') as table, \
         (output / 'review.tsv').open('w', encoding='utf-8', newline='') as review:
        writer = csv.writer(table, delimiter='\t', lineterminator='\n')
        pending = csv.writer(review, delimiter='\t', lineterminator='\n')
        header = ['原帖', '原始日期', '附件名', '正文首行', '状态', '候选数', '首选来源', '行号', '首选文件名', '依据', '首行精确命中行数']
        writer.writerow(header)
        pending.writerow(header)
        for item in results:
            message = original[item['external_id']]
            filename = message.get('file_name') or ''
            first = item['text'].partition('\n')[0].rstrip('\r')
            refs = stems.get(first, [])
            analysis = item['analysis']
            status = analysis['status']
            top = next(iter(analysis['candidates']), {})
            totals['全部'][status] += 1
            archive = re.search(r'(?i)\.(rar|zip|7z)$', filename)
            if filename.lower().endswith('.torrent'):
                totals['种子分发'][status] += 1
            else:
                totals['压缩附件' if archive else '其他消息'][status] += 1
            if re.search(r'(?i)[._]part\d+\.(rar|zip|7z)$', filename):
                totals['分卷附件'][status] += 1
            if '转载' in item['text']:
                totals['正文含“转载”'][status] += 1
            totals['首行精确命中 ' + ('多行' if len(refs) > 1 else str(len(refs)))][status] += 1
            if len(refs) == 1:
                assert (top.get('source'), top.get('line_no')) == refs[0], item['url']
                totals['唯一精确行排首位'][True] += 1
            row = [item['url'], item['date'], filename, first, labels[status], analysis['total'],
                   top.get('source'), top.get('line_no'), top.get('file_name'), analysis.get('note') or '、'.join(top.get('reasons', [])), len(refs)]
            writer.writerow(row)
            if status == 'candidate' or (status == 'unmatched' and archive):
                pending.writerow(row)
            print(json.dumps(item, ensure_ascii=False), file=raw)
    for group, counts in totals.items():
        print(group, dict(counts))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('export', type=Path, help='HTML 分页目录或 Telegram Desktop JSON 文件')
    parser.add_argument('--ref', type=Path, help='包含固定快照的本地 vn_patch 仓库')
    parser.add_argument('--channel', required=True)
    parser.add_argument('--binary', type=Path, default=filelists.ROOT / 'target/debug/vn-patch-auto')
    parser.add_argument('--output', type=Path, required=True, help='保存逐条匹配 JSONL 和 TSV 的目录')
    options = parser.parse_args()
    if not __debug__:
        parser.error('请关闭 Python 优化模式以执行验收断言')
    data = convert(options.export) if options.export.is_dir() else json.loads(options.export.read_bytes())
    with tempfile.TemporaryDirectory() as tmp:
        verify(options, Path(tmp), data)
