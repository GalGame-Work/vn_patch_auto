#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""将 Telegram Desktop 的单频道 HTML 分页转为工作台可导入的 JSON。只解析本地文本。"""
import argparse
from datetime import datetime
from html.parser import HTMLParser
import json
from pathlib import Path
import re


class Page(HTMLParser):
    def __init__(self):
        super().__init__()
        self.stack = []
        self.messages = []
        self.message = None
        self.name = ''
        self.dates = 0
        self.pagination = set()

    def handle_starttag(self, tag, attrs):
        attr = dict(attrs)
        classes = set(attr.get('class', '').split())
        if tag == 'br':
            self.handle_data('\n')
        if tag == 'a' and 'pagination' in classes:
            self.pagination.add(attr.get('href'))
        if tag == 'a' and self.message is not None:
            href = attr.get('href') or ''
            if self.inside('reply_to'):
                reply = re.search(r'#go_to_message(\d+)$', href)
                if reply:
                    self.message['reply_to_message_id'] = int(reply[1])
            elif self.inside('text') and href:
                self.message.setdefault('text_entities', []).append({'type': 'text_link', 'href': href})
        if tag not in ('div', 'a'):
            return
        field = None
        if 'message' in classes:
            match = re.fullmatch(r'message(-?\d+)', attr.get('id', ''))
            if not match or self.message is not None:
                raise ValueError('无法识别的消息编号或嵌套消息')
            self.message = {'id': int(match[1]), 'type': 'service' if 'service' in classes else 'message',
                            'text': ''}
        elif self.message is None:
            if 'text' in classes and self.inside('page_header'):
                field = 'name'
        elif self.message['type'] == 'service':
            if 'body' in classes:
                field = 'text'
        elif {'date', 'pull_right'} <= classes:
            self.message['date'] = datetime.strptime(attr['title'], '%d.%m.%Y %H:%M:%S UTC%z').isoformat()
        elif 'text' in classes:
            field = 'text'
        elif self.inside('media_file') and 'title' in classes:
            field = 'file_name'
        elif self.inside('media_file') and 'status' in classes:
            field = 'file_size_display'
        elif 'media_poll' in classes:
            field = 'poll'
        elif 'media_photo' in classes:
            self.message['media_type'] = 'photo'
        self.stack.append((tag, classes, field, []))

    def inside(self, name):
        return any(name in item[1] for item in self.stack)

    def handle_data(self, data):
        for _, _, field, parts in reversed(self.stack):
            if field:
                parts.append(data)
                return

    def handle_endtag(self, tag):
        if tag not in ('div', 'a'):
            return
        if not self.stack or self.stack[-1][0] != tag:
            raise ValueError(f'HTML 标签不配对，行 {self.getpos()[0]}')
        _, classes, field, parts = self.stack.pop()
        if field == 'name':
            self.name = ''.join(parts).strip()
        elif field:
            value = ''.join(parts).strip()
            if field == 'poll':
                value = '\n'.join(s.strip() for s in value.splitlines() if s.strip())
            if self.message.get(field):
                value = self.message[field] + '\n' + value
            self.message[field] = value
        if 'message' in classes:
            if self.message['type'] == 'service' and self.message['id'] < 0:
                self.dates += 1
            elif self.message['id'] <= 0:
                raise ValueError('消息编号应为正整数')
            elif self.message['type'] == 'message' and 'date' not in self.message:
                raise ValueError(f"未识别消息 #{self.message['id']} 的日期，请检查导出格式")
            else:
                self.messages.append(self.message)
            self.message = None


def convert(directory):
    pages = {}
    for path in directory.glob('messages*.html'):
        match = re.fullmatch(r'messages(\d*)\.html', path.name)
        if not match:
            continue
        number = int(match[1] or 1)
        expected = 'messages.html' if number == 1 else f'messages{number}.html'
        if path.name != expected or number in pages or path.is_symlink() or not path.is_file():
            raise ValueError(f'重复或无效分页 {path}')
        pages[number] = path
    if not pages or sorted(pages) != list(range(1, len(pages) + 1)):
        raise ValueError('需要从 messages.html 开始的连续分页')
    output = {'messages': []}
    seen = set()
    for number, path in sorted(pages.items()):
        page = Page()
        page.feed(path.read_text(encoding='utf-8-sig'))
        page.close()
        expected = {pages[i].name for i in (number - 1, number + 1) if i in pages}
        if page.pagination != expected:
            raise ValueError(f'{path.name} 上下页链接不符，请检查是否缺页或混入其他导出')
        if page.stack or not page.messages or not page.name or page.name != output.setdefault('name', page.name):
            raise ValueError(f'{path.name} 不完整、没有消息或频道名称不一致')
        for item in page.messages:
            if item['id'] in seen:
                raise ValueError(f"{path.name} 重复消息 #{item['id']}")
            seen.add(item['id'])
            output['messages'].append(item)
        print(f'{path.name} 正编号 {len(page.messages)} 条，日期分隔 {page.dates} 条')
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    parser.add_argument('--output', required=True, type=Path)
    args = parser.parse_args()
    if args.output.suffix.lower() != '.json':
        parser.error('输出文件应使用 .json 后缀')
    data = convert(args.directory)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with args.output.open('x', encoding='utf-8') as fp:
        json.dump(data, fp, ensure_ascii=False, indent=2)
        fp.write('\n')
    print(data['name'], '普通消息', sum(m['type'] == 'message' for m in data['messages']), args.output)


if __name__ == '__main__':
    main()
