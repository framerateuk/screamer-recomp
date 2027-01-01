#!/usr/bin/env python3
"""List the fs:/gs:-prefixed instructions of a DOS/4GW (LE) program that a recursive disassembly reaches.

    python3 segsites.py GAME.EXE [--gaps] [--loads] > sites.txt          # "link-address bytes text" per line

The disassembly starts at the entry point and at every code address a fixup names, and follows calls and
jumps; data between functions is never read as code (a plain linear sweep finds hundreds of false fs:/gs:
"instructions" in data). Code reached only through computed calls is missed by that: with `gaps`, a second pass
also starts at each stretch of code bytes the first left unread (after its nop / int3 padding): a copy of the
polygon clipper is there; callers filter what that pass finds (it reads data too). With `loads`, the instructions that load fs or gs are listed as well (`mov`, `pop`, `lfs` / `lgs`).
Needs capstone (pip install capstone).
"""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from le_load import load  # noqa: E402

import capstone  # noqa: E402
from capstone import x86  # noqa: E402


def sites(path, gaps=False, loads=False):
    img = load(path)
    mem = bytes(img.mem)
    code = [(o["base"], o["base"] + o["vsize"]) for o in img.objects if o["flags"] & 4]

    def incode(a):
        return any(lo <= a < hi for lo, hi in code)

    md = capstone.Cs(capstone.CS_ARCH_X86, capstone.CS_MODE_32)
    md.detail = True
    seen = set()  # instruction starts
    covered = set()  # every byte of them (for the gap pass)
    found = {}

    def walk(work):
        while work:
            a = work.pop()
            while incode(a) and a not in seen:
                ins = next(md.disasm(mem[a:a + 16], a, 1), None)
                if ins is None:
                    break
                seen.add(a)
                covered.update(range(a, a + ins.size))
                b = ins.bytes
                if b[0] in (0x64, 0x65) or (len(b) > 1 and b[0] in (0x66, 0xF2, 0xF3) and b[1] in (0x64, 0x65)):
                    found[a] = (b.hex(), f"{ins.mnemonic} {ins.op_str}")
                elif loads and (ins.mnemonic in ("lfs", "lgs") or (ins.mnemonic in ("mov", "pop") and ins.op_str[:3] in ("fs,", "gs,", "fs", "gs"))):
                    found[a] = (b.hex(), f"{ins.mnemonic} {ins.op_str}")
                g = ins.groups
                if x86.X86_GRP_JUMP in g or x86.X86_GRP_CALL in g:
                    op = ins.operands[0] if ins.operands else None
                    if op is not None and op.type == x86.X86_OP_IMM:
                        work.append(op.imm)
                    if ins.mnemonic == "jmp":
                        break
                if x86.X86_GRP_RET in g or ins.mnemonic in ("hlt", "iret", "iretd") or ins.mnemonic.startswith("ljmp"):
                    break
                a += ins.size

    walk([img.eip] + [t for t in img.fixups.values() if incode(t)])
    if gaps:
        starts = []
        for lo, hi in code:
            a = lo
            while a < hi:
                if a in covered:
                    a += 1
                    continue
                s = a
                while a < hi and a not in covered:
                    a += 1
                while s < a and mem[s] in (0x90, 0xCC, 0x00):
                    s += 1
                if s < a:
                    starts.append(s)
        walk(starts)
    return found


if __name__ == "__main__":
    for a, (hx, text) in sorted(sites(sys.argv[1], "--gaps" in sys.argv[2:], "--loads" in sys.argv[2:]).items()):
        print(f"{a:x} {hx} {text}")
