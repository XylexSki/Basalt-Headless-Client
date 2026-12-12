#!/usr/bin/env python3
"""Pack the block light properties dumped by Dump.java into
src/view/light_states.bin (read by src/view/light.rs).

    javac -cp "<client-named.jar>:<libraries>" Dump.java
    java -cp "<client-named.jar>:<libraries>:." Dump states.txt
    python3 pack.py states.txt ../../src/view/light_states.bin

Format (little endian): b"BLT1", u32 state count, u16 shape count, then per
state [emission << 4 | light_block, shape index (0 = no shape)], then per
shape six faces (down, up, north, south, west, east) of 16 u16 rows.
"""
import struct, sys

rows = [l.split() for l in open(sys.argv[1])]
shapes = {}
states = []
for r in rows:
    sid, emission, light_block, empty = map(int, r[:4])
    assert sid == len(states), "state ids must be contiguous"
    if empty:
        index = 0
    else:
        key = tuple(r[4:10])
        index = shapes.setdefault(key, len(shapes) + 1)
    states.append((emission << 4 | light_block, index))
assert len(shapes) < 256
out = bytearray(b"BLT1")
out += struct.pack("<IH", len(states), len(shapes))
for a, b in states:
    out += bytes([a, b])
for key in sorted(shapes, key=shapes.get):
    for face in key:
        for j in range(16):
            out += struct.pack("<H", int(face[j * 4:j * 4 + 4], 16))
open(sys.argv[2], "wb").write(out)
print(len(states), "states,", len(shapes), "shapes,", len(out), "bytes")
