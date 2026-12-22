# SPDX-License-Identifier: MPL-2.0
import tempfile
from pathlib import Path
import unittest

from telegram_html import convert


HEADER = '<div class="page_header"><div class="text bold">频道</div></div>'
DATE = '<div class="pull_right date details" title="26.01.2022 14:15:51 UTC+08:00"></div>'
MESSAGE = f'''<div class="message default clearfix joined" id="message2">{DATE}
<div class="reply_to details"><a href="#go_to_message1">回复</a></div>
<div class="media clearfix pull_left media_file"><div class="title bold">【黙示汉化组】家の恋人.rar</div>
<div class="status details">1.6 MB</div></div>
<div class="text">[Argonauts][20190426]家の恋人[v22726][Windows][黙示游戏中文化兴趣小组][20190603][CHS]<br>
<blockquote><a href="https://t.me/vn_patch/2">标题&amp;链接</a></blockquote></div>
<div class="reaction">赞</div></div>'''.replace('<br>\n', '<br>')


class TelegramHtmlTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.first = self.root / 'messages.html'
        self.second = self.root / 'messages2.html'
        self.first.write_text(HEADER + '<div class="message service" id="message-1"></div>'
                              '<div class="message service" id="message1"></div>' + MESSAGE +
                              '<a class="pagination block_link" href="messages2.html">下一页</a>', encoding='utf8')
        self.previous = HEADER + '<a class="pagination block_link" href="messages.html">上一页</a>'

    def test_pagination_and_attachment_without_caption(self):
        self.second.write_text(self.previous + f'<div class="message default" id="message366">{DATE}'
                               '<div class="media_file"><div class="title bold">【绿茶汉化组】アマツツミ.part2.rar</div></div></div>', encoding='utf8')
        service, post, part = convert(self.root)['messages']
        self.assertEqual((service['type'], service['id']), ('service', 1))
        self.assertEqual(post['date'], '2022-01-26T14:15:51+08:00')
        self.assertEqual(post['reply_to_message_id'], 1)
        self.assertEqual(post['text_entities'][0]['href'], 'https://t.me/vn_patch/2')
        self.assertEqual(post['text'].splitlines(), ['[Argonauts][20190426]家の恋人[v22726][Windows][黙示游戏中文化兴趣小组][20190603][CHS]', '标题&链接'])
        self.assertEqual((post['file_name'], post['file_size_display']), ('【黙示汉化组】家の恋人.rar', '1.6 MB'))
        self.assertEqual((part['id'], part['text'], part['file_name']), (366, '', '【绿茶汉化组】アマツツミ.part2.rar'))

    def test_incomplete_pages_and_duplicate_ids_fail(self):
        with self.assertRaisesRegex(ValueError, '上下页'):
            convert(self.root)
        for html in (MESSAGE, MESSAGE[:-6], MESSAGE.replace(DATE, '')):
            self.second.write_text(self.previous + html, encoding='utf8')
            with self.assertRaises(ValueError):
                convert(self.root)
