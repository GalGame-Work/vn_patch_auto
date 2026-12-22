# SPDX-License-Identifier: MPL-2.0
import csv
import io
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

from verify_telegram import fold_width, report


class WidthReportTest(unittest.TestCase):
    def test_verbatim_and_width_only_hits_are_separate(self):
        stem = '[社][20010101]ガール！[v42][Windows][Can／need][20250101][CHS]'
        post = '［社］［２００１０１０１］ｶﾞｰﾙ!［ｖ４２］［Ｗｉｎｄｏｗｓ］［Can/need］［２０２５０１０１］［ＣＨＳ］'
        self.assertEqual(fold_width(post), fold_width(stem))
        self.assertNotEqual(fold_width('①Ⅳ'), fold_width('１ＩＶ'))
        source = '目录/Filelist.txt'
        candidate = {'source': source, 'line_no': 1, 'file_name': stem + '.rar'}
        inputs = [{'source': source, 'content': '目录/' + candidate['file_name']}]
        results = [{'external_id': key, 'url': 'https://t.me/example/' + key, 'text': text, 'date': '',
                    'analysis': {'status': 'clear', 'total': 1, 'candidates': [candidate]}}
                   for key, text in [('1', stem), ('2', post)]]
        with tempfile.TemporaryDirectory() as tmp, redirect_stdout(io.StringIO()):
            report(Path(tmp), results, {'1': {}, '2': {}}, inputs)
            with (Path(tmp) / 'width.tsv').open(encoding='utf-8') as file:
                row, = csv.DictReader(file, delimiter='\t')
            self.assertEqual(row['正文首行'], post)
            self.assertEqual(row['首选文件名'], candidate['file_name'])
            self.assertEqual(row['首行精确命中行数'], '0')
            self.assertEqual(row['首行统一全半角后命中行数'], '1')
