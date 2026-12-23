"""Builds the guide: python src/build.py

src/ko/*.html      page bodies in Korean, the source text
src/i18n/<l>.json  Korean segment -> translation (markup: see segments.py)
img/<l>/*.webp     screenshots of the app in each language
Korean pages go to the site root, the others to <l>/. The build stops at a
segment without a translation, a missing picture or a dead link.
"""
import json
import re
import sys
from pathlib import Path

import segments

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / 'src'
SITE = 'https://corrupt3904.github.io/lapiSwitch/'
UPDATED = '2026-12-23'
VERSION = 'v0.1.0 (7426d1c)'
LANGS = {'ko': '한국어', 'en': 'English', 'zh': '简体中文', 'ja': '日本語', 'ru': 'Русский'}
HTML_LANG = {'zh': 'zh-Hans'}
FONT = {'ko': 'Noto+Sans+KR', 'en': 'Noto+Sans', 'zh': 'Noto+Sans+SC', 'ja': 'Noto+Sans+JP', 'ru': 'Noto+Sans'}
PAGES = ['index', 'flash', 'bootloader', 'dump', 'parse', 'advanced', 'edit', 'progress', 'recovery', 'reference']

UI = {
    'ko': dict(guide='lapiSwitch 사용 설명서', icon='lapiSwitch 아이콘', based='{v} 화면 기준', updated='{d} 업데이트', toc='목차',
               prev='← 이전', next='다음 →', pager='이전·다음 페이지', top='맨 위로', zoomed='확대한 화면', zoom='크게 보기', langs='언어',
               footer='화면 예시의 기기 정보와 경로는 미리보기 값입니다.'),
    'en': dict(guide='lapiSwitch User Guide', icon='lapiSwitch icon', based='Based on {v}', updated='Updated {d}', toc='Contents',
               prev='← Previous', next='Next →', pager='Previous and next page', top='Back to top', zoomed='Enlarged picture', zoom='enlarge', langs='Language',
               footer='Device details and paths in the pictures are preview values.'),
    'zh': dict(guide='lapiSwitch 使用说明', icon='lapiSwitch 图标', based='基于 {v} 的画面', updated='更新于 {d}', toc='目录',
               prev='← 上一页', next='下一页 →', pager='上一页和下一页', top='返回顶部', zoomed='放大的画面', zoom='放大', langs='语言',
               footer='画面示例中的设备信息和路径为预览值。'),
    'ja': dict(guide='lapiSwitch ユーザーガイド', icon='lapiSwitch アイコン', based='{v} の画面を基準', updated='{d} 更新', toc='目次',
               prev='← 前へ', next='次へ →', pager='前後のページ', top='一番上へ', zoomed='拡大した画面', zoom='拡大', langs='言語',
               footer='画面例のデバイス情報とパスはプレビュー用の値です。'),
    'ru': dict(guide='Руководство lapiSwitch', icon='Значок lapiSwitch', based='По версии {v}', updated='Обновлено {d}', toc='Содержание',
               prev='← Назад', next='Далее →', pager='Предыдущая и следующая страницы', top='Наверх', zoomed='Увеличенное изображение', zoom='увеличить', langs='Язык',
               footer='Данные устройства и пути на изображениях приведены для примера.'),
}

# (name in the contents, subtitle)
TITLES = {
    'ko': [('시작하기', 'Lenovo TB520FU(<code>lapis</code>)·TB522FU(<code>mojito</code>)의 펌웨어 플래싱(리전 변경), 부트로더 언락/리락, DeviceInfo 덤프·파싱·수정, 고급 작업을 화면 순서대로 설명합니다.'),
           ('펌웨어 플래싱', '공식 펌웨어를 설치하면서 기기 리전을 바꿉니다.'), ('부트로더 언락/리락', 'DeviceInfo의 부트로더 잠금 플래그를 바꿉니다.'),
           ('DeviceInfo 덤프', 'DeviceInfo를 읽어 파일로 저장합니다.'), ('DeviceInfo 파싱', '저장된 DeviceInfo 파일을 필드별로 봅니다.'),
           ('고급 작업', '이미지·파티션 도구와 단순 펌웨어 플래싱'), ('DeviceInfo 수정', 'DeviceInfo 필드를 직접 고칩니다.'),
           ('진행 화면과 결과', '모든 작업이 함께 쓰는 진행 단계, 확인창, 완료와 중단'), ('이어하기와 원본 복구', '중단된 작업을 잇거나 원래 구성으로 되돌립니다.'),
           ('설정과 문제 해결', '앱 설정, 백업·로그 위치, 자주 묻는 질문')],
    'en': [('Getting started', 'A screen-by-screen guide to firmware flashing (region change), bootloader unlock/relock, DeviceInfo dump, parse and edit, and the advanced tasks for the Lenovo TB520FU (<code>lapis</code>) and TB522FU (<code>mojito</code>).'),
           ('Firmware flashing', 'Install official firmware and change the device region.'), ('Bootloader unlock/relock', 'Change the bootloader lock flags in DeviceInfo.'),
           ('Dump DeviceInfo', 'Read DeviceInfo and save it to a file.'), ('Parse DeviceInfo', 'View a saved DeviceInfo file field by field.'),
           ('Advanced tasks', 'Image and partition tools, and simple firmware flashing'), ('DeviceInfo edit', 'Edit DeviceInfo fields directly.'),
           ('Progress and results', 'The steps, prompts, completion and interruption shared by all tasks'), ('Resume and recovery', 'Continue an interrupted run or go back to the original configuration.'),
           ('Settings and troubleshooting', 'App settings, backup and log locations, common questions')],
    'zh': [('入门', '按画面顺序介绍 Lenovo TB520FU（<code>lapis</code>）和 TB522FU（<code>mojito</code>）的固件刷写（更改区域）、引导加载程序解锁/重新锁定、DeviceInfo 转储、解析、修改以及高级任务。'),
           ('固件刷写', '安装官方固件并更改设备区域。'), ('引导加载程序解锁/重新锁定', '更改 DeviceInfo 中的引导加载程序锁定标志。'),
           ('DeviceInfo 转储', '读取 DeviceInfo 并保存为文件。'), ('解析 DeviceInfo', '按字段查看已保存的 DeviceInfo 文件。'),
           ('高级任务', '镜像和分区工具，以及简单固件刷写'), ('DeviceInfo 修改', '直接修改 DeviceInfo 字段。'),
           ('进度画面与结果', '所有任务共用的步骤、确认窗口、完成与中断'), ('继续与还原', '继续被中断的任务，或恢复到原始配置。'),
           ('设置与问题解决', '应用设置、备份和日志位置、常见问题')],
    'ja': [('はじめに', 'Lenovo TB520FU（<code>lapis</code>）・TB522FU（<code>mojito</code>）のファームウェア書き込み（リージョン変更）、ブートローダーのアンロック/再ロック、DeviceInfo のダンプ・解析・編集、高度な作業を画面の順に説明します。'),
           ('ファームウェア書き込み', '公式ファームウェアをインストールし、デバイスのリージョンを変更します。'), ('ブートローダーのアンロック/再ロック', 'DeviceInfo のブートローダーのロックフラグを変更します。'),
           ('DeviceInfo ダンプ', 'DeviceInfo を読み取り、ファイルに保存します。'), ('DeviceInfo の解析', '保存した DeviceInfo ファイルをフィールドごとに表示します。'),
           ('高度な作業', 'イメージとパーティションのツール、シンプル書き込み'), ('DeviceInfo 編集', 'DeviceInfo のフィールドを直接編集します。'),
           ('進行画面と結果', 'すべての作業に共通のステップ、確認、完了と中断'), ('再開と復元', '中断した作業を続けるか、元の構成に戻します。'),
           ('設定とトラブルシューティング', 'アプリの設定、バックアップとログの場所、よくある質問')],
    'ru': [('Начало работы', 'Пошаговое описание прошивки (смены региона), разблокировки/блокировки загрузчика, дампа, разбора и изменения DeviceInfo и расширенных задач для Lenovo TB520FU (<code>lapis</code>) и TB522FU (<code>mojito</code>).'),
           ('Прошивка', 'Установка официальной прошивки и смена региона устройства.'), ('Разблокировка/блокировка загрузчика', 'Изменение флагов блокировки загрузчика в DeviceInfo.'),
           ('Дамп DeviceInfo', 'Чтение DeviceInfo и сохранение в файл.'), ('Разбор DeviceInfo', 'Просмотр сохранённого файла DeviceInfo по полям.'),
           ('Расширенные задачи', 'Инструменты для образов и разделов, простая прошивка'), ('Изменение DeviceInfo', 'Прямое изменение полей DeviceInfo.'),
           ('Ход операции и результат', 'Шаги, запросы, завершение и прерывание — общие для всех задач'), ('Продолжение и восстановление', 'Продолжить прерванную операцию или вернуть исходную конфигурацию.'),
           ('Настройки и решение проблем', 'Настройки приложения, место копий и журналов, частые вопросы')],
}

# Numbered markers that sit elsewhere because text wraps differently: number -> (x %, y %)
CONFIRM = {2: (27, 48.2), 3: (27, 61.4), 4: (27, 67.3), 5: (27, 73.3), 6: (27, 79.4), 7: (27, 85.5)}
PROGRESS = {3: (26.5, 44.9), 4: (69.1, 52.6), 5: (26.5, 64.9), 6: (26.5, 75.6), 7: (26.5, 82.1)}
PINS = {
    ('en', 'flash'): {8: (83.6, 95.2)}, ('zh', 'flash'): {8: (86.6, 95.2)},
    ('ja', 'flash'): {**CONFIRM, 8: (83.8, 95.2)},
    ('ru', 'flash'): {**CONFIRM, 6: (27, 80.4), 7: (27, 87.2), 8: (80.2, 95.2)},
    ('en', 'progress'): PROGRESS, ('ru', 'progress'): PROGRESS,
    ('ja', 'progress'): {**PROGRESS, 6: (26.5, 77.8), 7: (26.5, 84.1)},
}

HEADING = re.compile(r'(?:<section id="([^"]+)">\s*<h2>|<h2 id="([^"]+)">)<span class="no">\d+</span>(.*?)</h2>')


def page_url(lang, page):
    return SITE + ('' if lang == 'ko' else lang + '/') + ('' if page == 'index' else page + '.html')


def render(lang, page, body):
    ui, titles = UI[lang], TITLES[lang]
    at = PAGES.index(page)
    name, subtitle = titles[at]
    up = '' if lang == 'ko' else '../'
    title = ui['guide'] if page == 'index' else f"{name} · {ui['guide']}"
    toc = []
    for i, other in enumerate(PAGES):
        if other != page:
            toc.append(f'      <li class="page"><a href="{other}.html">{titles[i][0]}</a></li>')
            continue
        subs = ''.join(f'\n          <li><a href="#{a or b}">{t}</a></li>' for a, b, t in HEADING.findall(body))
        toc.append(f'      <li class="page current"><a href="{other}.html" aria-current="page">{titles[i][0]}</a>'
                   + (f'\n        <ol>{subs}\n        </ol>' if subs else '') + '</li>')
    langs = ''.join(
        f'\n        <a href="{up if l == "ko" else up + l + "/"}{page}.html" lang="{HTML_LANG.get(l, l)}" hreflang="{HTML_LANG.get(l, l)}"'
        + (' aria-current="true"' if l == lang else '') + f'>{label}</a>' for l, label in LANGS.items())
    pager = ''
    if at:
        pager += f'\n  <a class="prev" href="{PAGES[at - 1]}.html"><small>{ui["prev"]}</small>{titles[at - 1][0]}</a>'
    if at + 1 < len(PAGES):
        pager += f'\n  <a class="next" href="{PAGES[at + 1]}.html"><small>{ui["next"]}</small>{titles[at + 1][0]}</a>'
    alternates = '\n'.join(f'<link rel="alternate" hreflang="{HTML_LANG.get(l, l)}" href="{page_url(l, page)}">' for l in LANGS)
    crumb = '' if page == 'index' else f'\n      <p class="crumb"><a class="home" href="index.html">{ui["guide"]}</a></p>'
    based = ui['based'].format(v=VERSION)
    return f'''<!doctype html>
<html lang="{HTML_LANG.get(lang, lang)}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>{title}</title>
<link rel="icon" href="{up}img/icon.png">
<link rel="canonical" href="{page_url(lang, page)}">
{alternates}
<link rel="alternate" hreflang="x-default" href="{page_url('en', page)}">
<link rel="preconnect" href="https://fonts.googleapis.com">
<link rel="preconnect" href="https://fonts.gstatic.com" crossorigin>
<link href="https://fonts.googleapis.com/css2?family={FONT[lang]}:wght@400;500;700&family=JetBrains+Mono:wght@400;500&display=swap" rel="stylesheet">
<link rel="stylesheet" href="{up}style.css">
</head>
<body>

<header class="hero">
  <div class="hero-inner gutter">
    <a class="home" href="index.html"><img src="{up}img/icon.png" alt="{ui['icon']}"></a>
    <div>{crumb}
      <h1>{ui['guide'] if page == 'index' else name}</h1>
      <p>{subtitle}</p>
      <nav class="langs" aria-label="{ui['langs']}">{langs}
      </nav>
      <div class="meta">
        <span class="chip">{based}</span>
        <span class="chip">{ui['updated'].format(d=UPDATED)}</span>
        <span class="chip">Windows x64</span>
      </div>
    </div>
  </div>
</header>

<div class="layout gutter">
  <details class="toc" id="toc">
    <summary>{ui['toc']}</summary>
    <ol>
{chr(10).join(toc)}
    </ol>
  </details>

<main>

{body.strip()}

<nav class="pager" aria-label="{ui['pager']}">{pager}
</nav>

</main>
</div>

<footer>
  <div class="inner gutter">{ui['guide']} · {based} · {UPDATED}. {ui['footer']}</div>
</footer>

<a class="top" href="#" aria-label="{ui['top']}">↑</a>

<dialog id="zoom" aria-label="{ui['zoomed']}" data-zoom="{ui['zoom']}">
  <img alt="">
  <p></p>
</dialog>

<script src="{up}guide.js"></script>
</body>
</html>
'''


def main():
    problems, out, used = [], {}, set()
    for lang in LANGS:
        table = {} if lang == 'ko' else json.loads((SRC / 'i18n' / f'{lang}.json').read_text('utf-8'))

        def look_up(segment):
            used.add(segment)
            if lang == 'ko':
                return segment
            if segment not in table:
                problems.append(f'{lang}: no translation: {segment[:70]}')
            return table.get(segment, segment)

        folder = ROOT if lang == 'ko' else ROOT / lang
        for page in PAGES:
            body = (SRC / 'ko' / f'{page}.html').read_text('utf-8')
            body = segments.translate(body, look_up)
            for number, (x, y) in PINS.get((lang, page), {}).items():
                body, count = re.subn(rf'style="[^"]*">{number}</span>', f'style="--x:{x}%;--y:{y}%">{number}</span>', body)
                assert count == 1, (lang, page, number)
            body = body.replace('{img}', ('' if lang == 'ko' else '../') + 'img/' + lang)
            out[folder / f'{page}.html'] = render(lang, page, body)
        problems += [f'{lang}: unused translation: {k[:70]}' for k in table if k not in used]
    ids = {path: set(re.findall(r'\bid="([^"]+)"', html)) for path, html in out.items()}
    pictures = set()
    for path, html in out.items():
        for link in re.findall(r'(?:href|src)="([^"]+)"', html):
            if re.match(r'https?:', link) or link == '#':
                continue
            name, _, anchor = link.partition('#')
            target = (path.parent / name).resolve() if name else path
            if target.suffix == '.webp':
                pictures.add(target)
            if target not in out and not target.is_file():
                problems.append(f'{path.relative_to(ROOT)}: missing {link}')
            elif anchor and anchor not in ids.get(target, ()):
                problems.append(f'{path.relative_to(ROOT)}: no anchor {link}')
    problems += [f'unused picture: {p.relative_to(ROOT)}' for p in ROOT.glob('img/*/*.webp') if p.resolve() not in pictures]
    if problems:
        sys.exit('\n'.join(problems))
    for path, html in out.items():
        path.parent.mkdir(exist_ok=True)
        path.write_text(html, 'utf-8', newline='\n')
    print(f'{len(out)} pages, {len(used)} segments, {len(pictures)} pictures')


if __name__ == '__main__':
    main()
