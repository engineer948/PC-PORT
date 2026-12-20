#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Normalise ps2autotests output before comparing it with the real-PS2 .expected files (DECISIONS D93).

Only libc printing differences are removed: the .expected files were printed by the 2014 ps2sdk printf, our
builds use the v1.1 newlib. Hex words are always compared exactly.
  * CR/LF -> LF, trailing blank lines dropped;
  * nan/inf in any case and sign -> "NaN" (the old printf printed every exponent-255 value as NaN);
  * "xxxxxxxx/<decimal float>" pairs -> "xxxxxxxx/<F>": the decimal is a rendering of the hex word beside it and
    the old printf rounds large values differently.
Usage: norm.py <file>   (prints the normalised text). Run with `python3 -I`.
"""
import re
import sys


def norm(text):
    out = []
    for line in text.replace('\r', '').split('\n'):
        line = re.sub(r'[+-]?(?:nan|inf)\b', 'NaN', line, flags=re.I)
        line = re.sub(r'\b([0-9a-f]{8})/(?:[+-]?\d+\.\d+|NaN)', r'\1/<F>', line)
        out.append(line)
    return '\n'.join(out).rstrip('\n') + '\n'


if __name__ == '__main__':
    with open(sys.argv[1], errors='replace') as f:
        sys.stdout.write(norm(f.read()))
