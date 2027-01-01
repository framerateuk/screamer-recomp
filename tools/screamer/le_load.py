#!/usr/bin/env python3
"""Load a DOS/4GW (Watcom) LE executable into a flat memory image with fixups applied.

    python3 tools/screamer/le_load.py GAME.EXE            # prints the object table and entry point
    from le_load import load; img = load(path)   # img.mem (bytearray from base 0), img.objects, img.eip,
                                                 # img.fixups ({place: target} of the 32-bit absolute ones)

Each object is placed at its own relocation base (from the object table), which is how Watcom
links them, so disassembly addresses match the linker's. Only internal-reference fixups
(the only kind a DOS/4GW game has) are applied.
"""
import struct, sys


class Image:
    pass


def load(path):
    d = open(path, "rb").read()
    le = struct.unpack_from("<I", d, 0x3C)[0]
    assert d[le:le + 2] in (b"LE", b"LX"), "not an LE/LX executable"
    u = lambda off: struct.unpack_from("<I", d, le + off)[0]
    page_size, npages = u(0x28), u(0x14)
    eip_obj, eip = u(0x18), u(0x1C)
    obj_tab, nobj, page_map = u(0x40), u(0x44), u(0x48)
    fix_pages, fix_recs, data_pages = u(0x68), u(0x6C), u(0x80)
    last_page = u(0x2C)

    objs = []
    for i in range(nobj):
        vsize, base, flags, pidx, pcnt, _ = struct.unpack_from("<6I", d, le + obj_tab + 24 * i)
        objs.append(dict(n=i + 1, vsize=vsize, base=base, flags=flags, pidx=pidx, pcnt=pcnt))
    top = max(o["base"] + max(o["vsize"], o["pcnt"] * page_size) for o in objs)
    mem = bytearray(top + 16)

    def page_number(i):              # 1-based logical page -> 1-based physical page (LE: 24-bit big-endian)
        b = d[le + page_map + 4 * (i - 1): le + page_map + 4 * i]
        return (b[0] << 16) | (b[1] << 8) | b[2]

    page_addr = {}
    for o in objs:
        for k in range(o["pcnt"]):
            lp = o["pidx"] + k
            pp = page_number(lp)
            size = last_page if pp == npages else page_size
            src = data_pages + (pp - 1) * page_size
            dst = o["base"] + k * page_size
            mem[dst:dst + size] = d[src:src + size]
            page_addr[lp] = dst

    nfix = 0
    fixups = {}                       # place of a 32-bit absolute address -> its target (img.fixups)
    for lp in range(1, npages + 1):
        a, b = struct.unpack_from("<II", d, le + fix_pages + 4 * (lp - 1))
        p = le + fix_recs + a
        end = le + fix_recs + b
        while p < end:
            src, flg = d[p], d[p + 1]; p += 2
            if src & 0x20:
                cnt = d[p]; p += 1
            else:
                srcoff = struct.unpack_from("<h", d, p)[0]; p += 2
            if flg & 3 != 0:
                raise ValueError(f"page {lp}: non-internal fixup flags {flg:#x}")
            if flg & 0x40:
                tobj = struct.unpack_from("<H", d, p)[0]; p += 2
            else:
                tobj = d[p]; p += 1
            stype = src & 0x0F
            if stype == 2:
                toff = 0
            elif flg & 0x10:
                toff = struct.unpack_from("<I", d, p)[0]; p += 4
            else:
                toff = struct.unpack_from("<H", d, p)[0]; p += 2
            if flg & 0x04:
                p += 4 if flg & 0x20 else 2   # additive value, rare; ignored
            if src & 0x20:
                offs = list(struct.unpack_from("<%dh" % cnt, d, p)); p += 2 * cnt
            else:
                offs = [srcoff]
            target = (objs[tobj - 1]["base"] + toff) & 0xFFFFFFFF   # offsets may wrap (negative)
            for so in offs:
                at = page_addr.get(lp, 0) + so
                if at < 0 or at + 4 > len(mem):
                    continue
                if stype == 7:                                   # 32-bit offset
                    struct.pack_into("<I", mem, at, target)
                    fixups[at] = target
                elif stype == 8:                                 # 32-bit self-relative
                    struct.pack_into("<i", mem, at, target - (at + 4))
                elif stype == 6:                                 # 16:32 pointer
                    struct.pack_into("<I", mem, at, target)
                elif stype == 5:                                 # 16-bit offset
                    struct.pack_into("<H", mem, at, target & 0xFFFF)
                nfix += 1
    img = Image()
    img.mem, img.objects, img.nfix, img.fixups = mem, objs, nfix, fixups
    img.eip = objs[eip_obj - 1]["base"] + eip
    return img


if __name__ == "__main__":
    img = load(sys.argv[1])
    for o in img.objects:
        print(f"obj {o['n']}: base {o['base']:#010x} size {o['vsize']:#x} flags {o['flags']:#x} pages {o['pcnt']}")
    print(f"entry {img.eip:#x}, {img.nfix} fixups applied")
