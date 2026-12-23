#!/usr/bin/env python3
"""Map Screamer Rally's 3dfx program (STRT3FX.EXE) onto Screamer 2's (S2_3DFX.EXE), address by address.

    python3 -I addrmap.py STRT3FX.EXE S2_3DFX.EXE [--rust out.rs] [--check addresses.txt] [--no-manual]

Both are Watcom / DOS/4GW LE programs built from largely the same engine. ScreamerRally-Recomp knows Rally's program
by its link-time addresses; given this map, the same knowledge applies to Screamer 2's wherever the code is the same.

Code: both images are loaded with their fixups (le_load.py, beside this script) and compared with every 32-bit absolute
address (a fixup) and every rel32 call / jump target blanked, so that code which only moved compares equal. Windows of
W bytes that occur exactly once in each program pair up; the pairs that keep their order (longest increasing run) are
kept, and runs of pairs with one offset make the code segments.

Data: in the paired code, an instruction that holds an absolute address in both programs gives a (Rally target,
Screamer 2 target) pair; those pairs, ordered the same way, make the data segments.

An address inside a segment maps with the segment's offset. Between two segments with the same offset it does too;
between segments with different offsets it is ambiguous (something was inserted or removed there) and is not mapped.
"""
import os
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from le_load import load  # noqa: E402

W = 12


def masked(img):
    m = bytearray(img.mem)
    for at in img.fixups:
        m[at:at + 4] = b"\xaa\xaa\xaa\xaa"
    code = [o for o in img.objects if o["flags"] & 0x4]   # executable objects
    for o in code:
        lo, hi = o["base"], o["base"] + o["vsize"]
        i = lo
        while i < hi - 5:
            b = m[i]
            if b in (0xE8, 0xE9) and i not in img.fixups:
                m[i + 1:i + 5] = b"\xbb\xbb\xbb\xbb"
                i += 5
                continue
            if b == 0x0F and 0x80 <= m[i + 1] <= 0x8F:
                m[i + 2:i + 6] = b"\xbb\xbb\xbb\xbb"
                i += 6
                continue
            i += 1
    return bytes(m)


def lis(pairs):
    """Longest strictly increasing (in s) subsequence of pairs sorted by r."""
    import bisect
    tails, tails_i, prev = [], [], [None] * len(pairs)
    for i, (_, s) in enumerate(pairs):
        k = bisect.bisect_left(tails, s)
        if k == len(tails):
            tails.append(s); tails_i.append(i)
        else:
            tails[k] = s; tails_i[k] = i
        prev[i] = tails_i[k - 1] if k else None
    out, i = [], tails_i[-1] if tails_i else None
    while i is not None:
        out.append(pairs[i]); i = prev[i]
    return out[::-1]


def segments(pairs, span):
    """Runs of pairs with one offset -> [rally_lo, rally_hi, delta]."""
    segs = []
    for r, s in pairs:
        d = s - r
        if segs and segs[-1][2] == d:
            segs[-1][1] = max(segs[-1][1], r + span)
        else:
            segs.append([r, r + span, d])
    # close the gap between neighbours with the same offset
    out = []
    for sg in segs:
        if out and out[-1][2] == sg[2]:
            out[-1][1] = sg[1]
        else:
            out.append(sg)
    return out


def code_map(R, S, rimg, simg):
    rcode = [o for o in rimg.objects if o["flags"] & 0x4]
    scode = [o for o in simg.objects if o["flags"] & 0x4]
    sidx = {}
    for o in scode:
        for i in range(o["base"], o["base"] + o["vsize"] - W):
            k = S[i:i + W]
            sidx[k] = -1 if k in sidx else i
    rcount = {}
    for o in rcode:
        for i in range(o["base"], o["base"] + o["vsize"] - W):
            k = R[i:i + W]
            rcount[k] = rcount.get(k, 0) + 1
    pairs = []
    for o in rcode:
        for i in range(o["base"], o["base"] + o["vsize"] - W):
            k = R[i:i + W]
            if len(set(k)) < 5 or rcount[k] != 1:
                continue
            s = sidx.get(k, -1)
            if s >= 0:
                pairs.append((i, s))
    return lis(pairs)


def lookup(segs, a):
    import bisect
    i = bisect.bisect_right([s[0] for s in segs], a) - 1
    if i >= 0 and a < segs[i][1]:
        return a + segs[i][2]
    # between two segments with one offset
    if 0 <= i < len(segs) - 1 and segs[i][2] == segs[i + 1][2]:
        return a + segs[i][2]
    return None


# Ranges checked by hand that the anchors miss (rally_lo, rally_hi, offset).
MANUAL = [
    # the polygon set-ups of the plain textured mode, clipped (ca4a0) and not (ca670): the dispatch table's
    # mode 0 (types 00h-20h, 140h-150h); a byte the sweep misreads as an instruction (ca991) breaks the anchors.
    # Instruction-for-instruction the same code at +1A60h (the offset of the next range, ca7d8). Without it the
    # Modern Renderer found no mode-0 material: no road, rock or car bodies (Deck, 18 Dec 2026).
    # (from ca14e: also the projection centre's two `add eax, 13Fh` at ca2b2 / ca37d, for widescreen)
    (0xca14e, 0xca7d8, 0x1a60),
    # set_view (53300; widescreen hooks it): the anchors start at 5330a; the 82 instructions match at 54d2c
    (0x53300, 0x5330a, 0x1a2c),
    # the 3D module's three per-frame object lists (57d90, 5af90, 5e190; 3200h bytes each, uninitialised, so no
    # anchor): every one of their 13 references in the code holds Rally's address + 1A30h (the draw distance
    # option moves them to larger buffers)
    (0x57d90, 0x61390, 0x1a30),
]


def main():
    args = sys.argv[1:]
    rust = check = None
    if "--rust" in args:
        rust = args[args.index("--rust") + 1]
    if "--check" in args:
        check = args[args.index("--check") + 1]
    # --no-manual: leave out the hand-checked Rally -> Screamer 2 ranges (for other pairs of programs)
    manual = [] if "--no-manual" in args else MANUAL
    args = [a for a in args if a != "--no-manual"]
    rimg, simg = load(args[0]), load(args[1])
    R, S = masked(rimg), masked(simg)
    cpairs = code_map(R, S, rimg, simg)
    csegs = segments(cpairs, W)
    for lo, hi, d in manual:
        assert not any(a < hi and lo < b for a, b, _ in csegs), f"manual range {lo:#x} overlaps a found one"
    csegs = sorted([list(c) for c in csegs] + [list(c) for c in manual])
    covered = sum(hi - lo for lo, hi, _ in csegs)
    rsize = sum(o["vsize"] for o in rimg.objects if o["flags"] & 0x4)
    print(f"code: {len(cpairs)} anchor pairs, {len(csegs)} segments, {covered:#x} of {rsize:#x} bytes "
          f"({100 * covered / rsize:.0f}%) inside a segment")
    # data pairs from fixups in mapped code
    dpairs = {}
    for at, tgt in rimg.fixups.items():
        s_at = lookup(csegs, at)
        if s_at is None or s_at not in simg.fixups:
            continue
        dpairs.setdefault(tgt, {}).setdefault(simg.fixups[s_at], 0)
        dpairs[tgt][simg.fixups[s_at]] += 1
    # the most common partner of each Rally target
    dp = sorted((r, max(c, key=c.get)) for r, c in dpairs.items())
    code_lo = min(o["base"] for o in rimg.objects if o["flags"] & 0x4)
    code_hi = max(o["base"] + o["vsize"] for o in rimg.objects if o["flags"] & 0x4)
    data = [(r, s) for r, s in dp if not (code_lo <= r < code_hi)]
    data = lis(data)
    dsegs = segments(data, 1)
    print(f"data: {len(data)} address pairs kept, {len(dsegs)} segments")
    segs = sorted(csegs + dsegs)
    if rust:
        with open(rust, "w") as f:
            f.write("// Generated by games/windows/Screamer 2 Recomp/tools/addrmap.py: Rally (STRT3FX.EXE) link address\n")
            f.write("// ranges -> offset to Screamer 2's (S2_3DFX.EXE). (rally_lo, rally_hi, offset)\n")
            f.write("pub const S2_3DFX_MAP: &[(u32, u32, i32)] = &[\n")
            for lo, hi, d in segs:
                f.write(f"    ({lo:#x}, {hi:#x}, {d}),\n")
            f.write("];\n")
        print("wrote", rust, len(segs), "segments")
    if check:
        ok = bad = 0
        for line in open(check):
            a = int(line.split()[0], 16)
            m = lookup(segs, a)
            if m is None:
                print(f"  {a:#08x}: not mapped")
                bad += 1
            else:
                ok += 1
        print(f"check: {ok} mapped, {bad} not")


if __name__ == "__main__":
    main()
