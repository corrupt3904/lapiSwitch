"""Splits the Korean page bodies into translatable segments.

A segment is the text of one block (paragraph, list item, table cell, caption
or alt text) in a short markup: **bold**, `code`, [link](href) and
{p:Primary} {u:Plain} {d:Danger} for button labels.
"""
import re

HANGUL = re.compile('[가-힣]')
BLOCK = re.compile(
    r'(</?(?:section|h2|h3|p|ol|ul|li|div|table|thead|tbody|tr|th|td|figure|figcaption|details|summary)\b[^>]*>'
    r'|<img\b[^>]*>|<span class="(?:no|pin)"[^>]*>\d+</span>|<b class="n">\d+</b>'
    r'|<x-(?:title|t)>|</x-(?:title|t)>)')
KIND = {'ui primary': 'p', 'ui': 'u', 'ui danger': 'd'}
CLASS = {v: k for k, v in KIND.items()}


def to_md(html):
    html = re.sub(r'<span class="(ui(?: primary| danger)?)">([^<]*)</span>', lambda m: '{%s:%s}' % (KIND[m[1]], m[2]), html)
    html = re.sub(r'</?code>', '`', html)
    html = re.sub(r'<a href="([^"]*)">(.*?)</a>', r'[\2](\1)', html)
    return re.sub(r'</?b>', '**', html)


def to_html(md):
    md = re.sub(r'\{([pud]):([^{}]*)\}', lambda m: '<span class="%s">%s</span>' % (CLASS[m[1]], m[2]), md)
    md = re.sub(r'`([^`]*)`', r'<code>\1</code>', md)
    md = re.sub(r'\*\*(.+?)\*\*', r'<b>\1</b>', md)
    return re.sub(r'\[([^\[\]]*)\]\(([^()\s]*)\)', r'<a href="\2">\1</a>', md)


def translate(body, look_up):
    """Replaces every Korean segment of `body` with `look_up(segment)`."""
    body = re.sub(r'<span class="(title|t)">([^<]*)</span>', r'<x-\1>\2</x-\1>', body)

    def text(part):
        lead, core, tail = re.fullmatch(r'(\s*)(.*?)(\s*)', part, re.S).groups()
        if not HANGUL.search(core):
            return part
        whole = re.fullmatch(r'<span>(.*)</span>', core, re.S)
        if whole:
            return lead + '<span>' + to_html(look_up(to_md(whole[1]))) + '</span>' + tail
        return lead + to_html(look_up(to_md(core))) + tail

    def block(part):
        return re.sub(r'alt="([^"]*)"', lambda m: 'alt="%s"' % look_up(m[1]) if HANGUL.search(m[1]) else m[0], part)

    parts = BLOCK.split(body)
    out = ''.join(block(p) if i % 2 else text(p) for i, p in enumerate(parts))
    return re.sub(r'<x-(title|t)>(.*?)</x-\1>', r'<span class="\1">\2</span>', out, flags=re.S)
