#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Build-compatibility patch for ps2autotests (ISC) built with the ps2dev v1.1 toolchain (DECISIONS D93).

Applied to a throw-away COPY of the sources, never to .quarantine/. The only change: the test thread gets the
program's gp register. The v1.1 newlib reaches _impure_ptr gp-relative, and common-ee.cpp creates the test thread
with gp_reg = 0 (the 2014 toolchain the tests were written with did not use gp in libc). CPU semantics of the
tests are unchanged. Run with `python3 -I`.
"""
import pathlib
import sys

p = pathlib.Path(sys.argv[1]) / 'common' / 'common-ee.cpp'
s = p.read_text()
old = '\tthreadParam.func               = (void*)&testThreadProc;\n'
if old not in s:
    sys.exit('port.py: common/common-ee.cpp changed upstream; re-check D93')
s = s.replace(old, old + '\textern void *_gp;\n\tthreadParam.gp_reg             = &_gp;\n', 1)
p.write_text(s)
