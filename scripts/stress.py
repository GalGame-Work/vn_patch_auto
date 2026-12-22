#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""并发重复执行离线回归，保留每次失败并检查指定测试确实执行。"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
CI_CASE = 'agent::tests::valid_input_submits_plan_then_human_review_creates_preview'
FILTERS = ('agent::tests::', 'concurrent_poll_queues', 'atomic_import_is_repeatable',
           'revisions_links_ambiguity', 'interrupted_download')


def executable():
    result = subprocess.run(['cargo', 'test', '-p', 'vn-patch-auto', '--no-run', '--message-format=json'],
                            cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True)
    for line in result.stdout.splitlines():
        data = json.loads(line)
        if data['reason'] == 'compiler-message':
            print(data['message']['rendered'], file=sys.stderr)
        if (data['reason'] == 'compiler-artifact' and data['target']['name'] == 'vn-patch-auto'
                and data['profile']['test'] and data.get('executable')):
            return data['executable']
    raise RuntimeError('找不到后端测试程序')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--rounds', type=int, default=240)
    parser.add_argument('--jobs', type=int, default=6)
    parser.add_argument('--ci-case', action='store_true', help='仅重复原 CI 失败用例')
    args = parser.parse_args()
    if min(args.rounds, args.jobs) <= 0:
        parser.error('并发数和轮数必须大于零')
    filters = (CI_CASE,) if args.ci_case else FILTERS
    command = [executable(), *filters, '--color', 'never']
    listing = subprocess.check_output([*command, '--list'], cwd=ROOT, text=True)
    tests = [s[:-6] for s in listing.splitlines() if s.endswith(': test')]
    if CI_CASE not in tests or not all(any(f in t for t in tests) for f in filters):
        raise RuntimeError(f'指定用例未全部找到，实际为 {tests}')

    def run(index):
        result = subprocess.run(command, cwd=ROOT, text=True, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT)
        passed = result.returncode == 0 and f'test result: ok. {len(tests)} passed;' in result.stdout
        return index, passed, result.stdout

    failed = 0
    with ThreadPoolExecutor(args.jobs) as workers:
        for index, passed, output in workers.map(run, range(1, args.rounds + 1)):
            if not passed:
                failed += 1
                print(f'第 {index} 轮失败\n{output}', file=sys.stderr)
    print(f'并发 {args.jobs}，每轮 {len(tests)} 个测试，共 {args.rounds} 轮，失败 {failed} 轮')
    if failed:
        sys.exit(1)


if __name__ == '__main__':
    main()
