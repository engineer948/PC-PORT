#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Runs INSIDE the ps2dev v1.1 container (gcc 3.2.3, no make): builds one ps2autotests directory the way
# common/common-ee.mk does, but links with the toolchain's default crt0/linker script (the 2014 crt0-ee.s needs
# symbols this ps2sdk no longer has). DECISIONS D93.
# usage: inner-build.sh <dir under tests/> "<targets>" "<extra sources>" "<extra libs>"
set -e
C=/src/common
INC="-I$PS2DEV/ee/ee/include -I$PS2SDK/ee/include -I$PS2SDK/common/include -I. -I$C"
FL="-D_EE -O2 -G0 -Wall"
cd "$C"
[ -f common-ee.o ] || ee-g++ $FL $INC -c common-ee.cpp -o common-ee.o
cd "/src/tests/$1"
objs=""
for s in $3; do
  o="${s%.*}.o"
  case "$s" in *.c) ee-gcc $FL $INC -c "$s" -o "$o" ;; *) ee-g++ $FL $INC -c "$s" -o "$o" ;; esac
  objs="$objs $o"
done
for t in $2; do
  if ee-g++ $FL $INC -c "$t.cpp" -o "$t.o" \
     && ee-gcc $FL -o "$t.elf" "$t.o" $objs "$C/common-ee.o" -L"$PS2SDK/ee/lib" $4 -lstdc++ -lc -lkernel; then
    echo "built $1/$t"
  else
    echo "FAILED $1/$t"
  fi
done
