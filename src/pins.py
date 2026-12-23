"""Finds where the numbers go on the pictures: python src/pins.py

Writes src/pins.json (picture -> language -> [number, x %, y %]), which
build.py puts on the pictures. Run it again after changing a picture; it needs
Pillow and numpy. A number is the one of the step or legend entry in the text.
"""
import json
from pathlib import Path

import numpy as np
from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
LANGS = ('ko', 'en', 'zh', 'ja', 'ru')
LEFT = 355  # beside a full-width row or checkbox

# Placed by hand, in percent. ALL is for every language, the others replace single numbers.
CONFIRM = {2: (26.3, 48.2), 3: (26.3, 61.4), 4: (26.3, 67.3), 5: (26.3, 73.3), 6: (26.3, 79.4), 7: (26.3, 85.5)}
PROGRESS = {3: (26.3, 44.9), 4: (69.1, 52.6), 5: (26.3, 64.9), 6: (26.3, 75.6), 7: (26.3, 82.1)}
HAND = {
    'dashboard': {
        'ALL': {1: (25.6, 8.0), 2: (1.8, 23.2), 3: (1.8, 86.1), 4: (27.0, 20.2), 5: (27.0, 41.5), 6: (96.0, 57.0), 7: (26.3, 96.4)},
    },
    'confirm': {
        'ALL': {1: (26.3, 26.9), 2: (26.3, 45.8), 3: (26.3, 59.0), 4: (26.3, 64.9), 5: (26.3, 70.9), 6: (26.3, 77.1), 7: (26.3, 83.0), 8: (85.7, 95.2)},
        'en': {8: (83.6, 95.2)}, 'zh': {8: (86.6, 95.2)}, 'ja': {**CONFIRM, 8: (83.8, 95.2)},
        'ru': {**CONFIRM, 6: (26.3, 80.4), 7: (26.3, 87.2), 8: (80.2, 95.2)},
    },
    'progress': {
        'ALL': {1: (26.3, 29.1), 2: (26.3, 35.4), 3: (26.3, 42.7), 4: (69.1, 50.5), 5: (26.3, 62.7), 6: (26.3, 73.5), 7: (26.3, 80.0), 8: (26.3, 96.4)},
        'en': PROGRESS, 'ru': PROGRESS, 'ja': {**PROGRESS, 6: (26.3, 77.8), 7: (26.3, 84.1)},
    },
}


class Picture:
    """The boxes (x0, y0, x1, y1) of a picture, found by their straight edges."""

    def __init__(self, path):
        pixels = np.asarray(Image.open(path).convert('RGB')).astype(int)
        self.height, self.width = pixels.shape[:2]
        self.edges = np.abs(pixels[1:] - pixels[:-1]).max(2) > 5
        self.boxes = self.find(45, 26, 160)

    def find(self, wide, low, high):
        lines = []
        for y, row in enumerate(self.edges, 1):
            step = np.diff(np.r_[0, row.astype(int), 0])
            lines += [(y, int(a), int(b) - 1) for a, b in zip(np.where(step == 1)[0], np.where(step == -1)[0]) if b - a >= wide]
        found = []
        for y0, a, b in lines:
            for y1, c, d in lines:
                if low <= y1 - y0 <= high and abs(a - c) <= 3 and abs(b - d) <= 3:
                    box = (min(a, c), y0, max(b, d), y1)
                    # Rounded corners give the same box again on the next lines.
                    if not any(all(abs(m - n) < 6 for m, n in zip(box, other)) for other in found):
                        found.append(box)
                    break
        return found

    def buttons(self, keep):
        found = [b for b in self.boxes if 41 <= b[3] - b[1] <= 47 and b[2] - b[0] >= 65 and keep(b)]
        return sorted(found, key=lambda b: (b[1] // 12, b[0]))

    def corner(self, box):
        return box[0] - 4, box[1]

    def bottom(self, at=-1):
        """A button of the bottom row."""
        return self.corner(self.buttons(lambda b: b[1] > self.height - 80)[at])

    def right(self, at=0):
        """A button at the right end of a row, from the top."""
        rows = []
        for b in self.buttons(lambda b: 1270 <= b[2] <= 1300 and b[1] < self.height - 80):
            if not rows or b[1] - rows[-1][1] > 60:
                rows.append(b)
        return self.corner(rows[at])

    def dialog(self):
        """The right button of a dialog."""
        return self.corner(self.buttons(lambda b: 600 < b[0] and b[2] < 1100 and b[1] > 500 and b[1] < self.height - 120)[-1])

    def menu(self):
        """The selected entry of the menu, of one or two lines."""
        box = next(b for b in self.boxes if b[0] <= 18 and 46 <= b[3] - b[1] <= 70)
        return 24, (box[1] + box[3]) / 2

    def row(self, at=0):
        """A row of the first table; the rows end at a line."""
        ends = sorted({b[3] for b in self.boxes if 378 <= b[0] <= 380 and b[2] > 1290 and 40 <= b[3] - b[1] <= 80})
        return LEFT, ends[at] - 31

    def box(self, x, y):
        """The first box starting near x, below y."""
        return min((b for b in self.boxes if abs(b[0] - x) < 9 and b[1] >= y), key=lambda b: b[1])

    def beside(self, x, y, at=LEFT):
        b = self.box(x, y)
        return at, (b[1] + b[3]) / 2

    def small(self):
        """The first button in a list row, its text starts close to the edge."""
        b = next(b for b in self.boxes if 30 <= b[3] - b[1] <= 36 and 1000 < b[0] < 1150)
        return b[0] - 14, b[1] + 6

    def checkbox(self, left, right):
        """The last checkbox with its left edge between two x."""
        found = [b for b in self.find(9, 15, 24) if left <= b[0] <= right and b[2] - b[0] <= 24]
        b = max(found, key=lambda b: b[1])
        return b[0] - 24, (b[1] + b[3]) / 2


FIND = {
    'disclaimer': lambda p: [(4, p.dialog())],
    'drivers': lambda p: [(5, p.right())],
    'firmware': lambda p: [(1, p.right()), (2, p.row()), (3, p.bottom())],
    'country-search': lambda p: [(1, p.beside(337, 240, 314)), (2, p.beside(337, 390, 314)), (3, p.dialog())],
    'bootloader': lambda p: [(1, p.menu()), (2, p.right()), (3, p.corner(next(b for b in p.boxes if 378 <= b[0] <= 388 and 815 <= b[2] <= 835))), (4, p.bottom())],
    'bootloader-notice': lambda p: [(1, p.dialog())],
    'dump': lambda p: [(1, p.right()), (2, p.right(1)), (3, p.bottom())],
    'parse': lambda p: [(1, p.right()), (2, p.row()), (3, p.bottom())],
    'deviceinfo-edit': lambda p: [(1, p.menu()), (2, p.right()), (3, p.bottom())],
    'deviceinfo-edit-notice': lambda p: [(1, p.dialog())],
    'resume': lambda p: [(1, p.beside(381, 360)), (2, p.checkbox(376, 384)), (3, p.bottom())],
    'recovery': lambda p: [(1, (345.6, 79)), (2, p.right()), (3, p.right(1)), (4, p.checkbox(376, 384)), (5, p.bottom())],
    'image-info': lambda p: [(1, p.right()), (2, p.bottom()), (3, p.bottom(-2))],
    'convert-xml': lambda p: [(1, p.right()), (2, p.bottom())],
    'partition-dump-scan': lambda p: [(1, p.right()), (1, p.right(1)), (2, p.bottom())],
    'partition-dump': lambda p: [(3, p.beside(379, 400)), (4, p.bottom())],
    'partition-flash-scan': lambda p: [(1, p.right()), (1, p.bottom())],
    'partition-flash': lambda p: [(2, p.small()), (3, p.bottom())],
    'partition-review': lambda p: [(3, p.checkbox(298, 312)), (4, p.dialog())],
    'simple-flash': lambda p: [(1, (LEFT, 266)), (2, p.right()), (3, p.checkbox(376, 384)), (4, p.bottom())],
}


def main():
    pins = {name: {lang: [[n, x, y] for n, (x, y) in {**at['ALL'], **at.get(lang, {})}.items()] for lang in LANGS}
            for name, at in HAND.items()}
    for name, find in FIND.items():
        pins[name] = {}
        for lang in LANGS:
            picture = Picture(ROOT / 'img' / lang / f'{name}.webp')
            try:
                found = find(picture)
            except (IndexError, ValueError, StopIteration) as error:
                raise SystemExit(f'{lang}/{name}: not found') from error
            pins[name][lang] = [[n, round(x / picture.width * 100, 1), round(y / picture.height * 100, 1)] for n, (x, y) in found]
    lines = ',\n'.join(f'  "{name}": {json.dumps(at)}' for name, at in pins.items())
    (ROOT / 'src' / 'pins.json').write_text('{\n' + lines + '\n}\n', 'utf-8', newline='\n')
    print(f'{len(pins)} pictures')


if __name__ == '__main__':
    main()
