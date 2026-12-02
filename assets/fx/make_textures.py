#!/usr/bin/env python3
"""Текстуры частиц (ИГ-08): мягкие пятна без сторонних библиотек.
Запуск: python3 assets/fx/make_textures.py — перезапишет PNG рядом."""
import math, os, struct, zlib, random

HERE = os.path.dirname(os.path.abspath(__file__))

def png(name, size, pixel):
    rows = b''
    for y in range(size):
        row = b'\x00'
        for x in range(size):
            u = (x + 0.5) / size * 2 - 1
            v = (y + 0.5) / size * 2 - 1
            r, g, b, a = pixel(u, v)
            row += bytes(max(0, min(255, int(c * 255 + 0.5))) for c in (r, g, b, a))
        rows += row
    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data) & 0xffffffff)
    data = b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', size, size, 8, 6, 0, 0, 0))
    data += chunk(b'IDAT', zlib.compress(rows, 9)) + chunk(b'IEND', b'')
    with open(os.path.join(HERE, name), 'wb') as f:
        f.write(data)

def smooth(e0, e1, x):
    t = max(0.0, min(1.0, (x - e0) / (e1 - e0)))
    return t * t * (3 - 2 * t)

# Искра: яркий центр, быстрый спад
png('spark.png', 32, lambda u, v: (1, 1, 1, (1 - smooth(0.0, 1.0, math.hypot(u, v))) ** 2))

# Пламя: капля, шире внизу (v > 0 — низ картинки)
def flame(u, v):
    w = 0.55 + 0.35 * (v + 1) / 2
    d = math.hypot(u / w, v)
    return (1, 1, 1, (1 - smooth(0.2, 1.0, d)) ** 1.5)
png('flame.png', 64, flame)

# Дым: клубок из нескольких пятен, мягкий край
random.seed(7)
blobs = [(random.uniform(-0.35, 0.35), random.uniform(-0.35, 0.35), random.uniform(0.35, 0.6)) for _ in range(7)]
def smoke(u, v):
    a = 0.0
    for (x, y, r) in blobs:
        a = max(a, 1 - smooth(0.0, r, math.hypot(u - x, v - y)))
    a *= 1 - smooth(0.7, 1.0, math.hypot(u, v))
    return (1, 1, 1, a * 0.8)
png('smoke.png', 64, smoke)

# Снежинка: маленький мягкий диск
png('snow.png', 16, lambda u, v: (1, 1, 1, 1 - smooth(0.4, 1.0, math.hypot(u, v))))
