#!/usr/bin/env python3
"""Paints the made-up photos that tools/screenshots.sh puts in its scratch home.

    tools/shot-pictures.py OUT_DIR

Landscapes from layered noise, always the same for the same version of this file.
Needs numpy and ImageMagick.
"""
import pathlib
import subprocess
import sys

import numpy as np

WIDTH, HEIGHT = 2400, 1500


def color(text):
    return np.array([int(text[i:i + 2], 16) for i in (0, 2, 4)], dtype=float) / 255


def ramp(at, stops):
    """Colors for the values of `at` from [(position, "rrggbb"), ...]."""
    places = [p for p, _ in stops]
    colors = np.array([color(c) for _, c in stops])
    return np.stack([np.interp(at, places, colors[:, i]) for i in range(3)], axis=-1)


def noise(rng, size, cells, octaves=7, rough=0.5):
    """Smooth noise of `size` values, about -1 to 1."""
    total, height = np.zeros(size), 1.0
    for _ in range(octaves):
        points = rng.uniform(-1, 1, int(cells) + 2)
        x = np.linspace(0, cells, size, endpoint=False)
        i, f = x.astype(int), x % 1
        f = f * f * (3 - 2 * f)
        total += height * (points[i] * (1 - f) + points[i + 1] * f)
        height *= rough
        cells *= 2.03
    return total


def ridge(rng, level, tall, cells, rough=0.5, peaks=True):
    """The top edge of a mountain range, one height in pixels per column."""
    line = noise(rng, WIDTH, cells, rough=rough)
    if peaks:
        line = 1 - 2 * np.abs(line) ** 0.9
    return (level - tall * line) * HEIGHT


def cover(canvas, top, shade):
    """Paints `shade` below the line `top`, with a soft one pixel edge."""
    y = np.arange(HEIGHT)[:, None]
    mask = np.clip(y - top[None, :] + 0.5, 0, 1)[..., None]
    canvas[:] = canvas * (1 - mask) + shade * mask


def trees(rng, level, tall, spacing):
    """A line of firs: the top edge of a wood, one height per column."""
    top = np.full(WIDTH, level * HEIGHT) + noise(rng, WIDTH, 5) * 12
    ground = top.copy()
    x = np.arange(WIDTH)
    at = -20.0
    while at < WIDTH + 20:
        high = tall * rng.uniform(0.45, 1.0) * (0.75 + 0.5 * np.sin(at / 310) ** 2)
        half = high * rng.uniform(0.17, 0.24)
        away = np.abs(x - at) / half
        near = away < 1
        steps = 0.12 * ((away * 5) % 1)
        shape = high * np.clip(1 - away + steps * (away > 0.08), 0, 1)
        base = np.interp(at, x, ground)
        top[near] = np.minimum(top[near], base - shape[near])
        at += spacing * rng.uniform(0.35, 1.3)
    return top


def glow(x0, y0, radius):
    y, x = np.mgrid[0:HEIGHT, 0:WIDTH]
    return np.exp(-np.hypot((x - x0 * WIDTH), (y - y0 * HEIGHT)) / (radius * WIDTH))[..., None]


def stars(rng, canvas, count, below):
    for _ in range(count):
        x, y = rng.integers(2, WIDTH - 2), int(rng.uniform(0, below) * HEIGHT) + 2
        light = rng.uniform(0.15, 1) ** 2
        canvas[y, x] += light
        if light > 0.55:
            canvas[y - 1:y + 2, x - 1:x + 2] += light * 0.35


def reflect(rng, canvas, shore, tint, strength):
    """Turns everything below `shore` into water that mirrors what is above it."""
    line = int(shore * HEIGHT)
    rows = np.arange(HEIGHT - line)
    depth = rows / rows[-1]
    wave = noise(rng, len(rows), 60, octaves=4) * (0.8 + 9 * depth)
    for row in rows:
        source = np.clip(line - 1 - int(row * 0.94 + wave[row] * 1.2), 0, line - 1)
        shift = int(wave[row - 1] * 1.6)
        mirrored = np.roll(canvas[source], shift, axis=0)
        mix = strength * (1 - 0.45 * depth[row])
        canvas[line + row] = mirrored * mix + tint * (1 - mix)


def lake():
    rng = np.random.default_rng(11)
    y = np.linspace(0, 1, HEIGHT)[:, None] * np.ones((1, WIDTH))
    canvas = ramp(y, [(0, "2c4a7c"), (0.2, "6f7fb0"), (0.36, "d79aa6"), (0.48, "ffc490"), (0.6, "ffe3b0")])
    sun = (0.63, 0.45)
    canvas += glow(*sun, 0.16) * color("ff9a50") * 0.75 + glow(*sun, 0.035) * color("fff0c8") * 0.9
    for level, tall, cells, near, far in (
            (0.47, 0.085, 3.1, "a98ea9", "f2bd9d"), (0.52, 0.075, 4.2, "77709a", "d9a39d"),
            (0.565, 0.055, 5.0, "4b5580", "a98a98")):
        top = ridge(rng, level, tall, cells)
        shade = ramp(np.clip((np.arange(HEIGHT)[:, None] - top) / (0.16 * HEIGHT), 0, 1), [(0, near), (1, far)])
        cover(canvas, top, shade)
    canvas += glow(sun[0], sun[1] + 0.03, 0.12) * color("ff9a50") * 0.35
    cover(canvas, trees(rng, 0.625, 95, 26), color("2b3a55"))
    cover(canvas, trees(rng, 0.648, 150, 40), color("14223a"))
    reflect(rng, canvas, 0.655, color("35507c"), 0.86)
    mist = np.exp(-((y - 0.648) / 0.03) ** 2)[..., None]
    canvas = canvas * (1 - 0.34 * mist) + color("f0a9a0") * 0.34 * mist
    return canvas


def aurora():
    rng = np.random.default_rng(4)
    y = np.linspace(0, 1, HEIGHT)[:, None] * np.ones((1, WIDTH))
    canvas = ramp(y, [(0, "050b1e"), (0.4, "0b2340"), (0.65, "1b4a5c")])
    stars(rng, canvas, 1500, 0.6)
    rows = np.arange(HEIGHT)[:, None] / HEIGHT
    for base, tint, high in ((0.50, "3dffb0", 0.30), (0.43, "35d6c8", 0.34), (0.38, "8a6bff", 0.30)):
        hem = base + 0.07 * noise(rng, WIDTH, 2.2, octaves=3)
        rays = 0.55 + 0.45 * noise(rng, WIDTH, 46, octaves=3)
        band = 0.5 + 0.5 * np.clip(noise(rng, WIDTH, 2.5, octaves=2), -1, 1)
        up = hem[None, :] - rows
        light = np.where(up > 0, np.exp(-up / (high * 0.36)), np.exp(up / 0.012)) * rays * band
        canvas += light[..., None] * color(tint) * 0.8
    cover(canvas, ridge(rng, 0.62, 0.09, 3.4), color("0e2536"))
    cover(canvas, ridge(rng, 0.70, 0.06, 4.6), color("091a29"))
    cover(canvas, trees(rng, 0.735, 130, 34), color("040d16"))
    reflect(rng, canvas, 0.745, color("06182a"), 0.8)
    return canvas


def dunes():
    rng = np.random.default_rng(8)
    y = np.linspace(0, 1, HEIGHT)[:, None] * np.ones((1, WIDTH))
    canvas = ramp(y, [(0, "3b8fc4"), (0.45, "f6d9b0")])
    for level, tall, near, far in ((0.50, 0.05, "e7a15e", "c9783f"), (0.62, 0.08, "f0a850", "b5602c"),
                                   (0.80, 0.10, "f7b45c", "8f4320")):
        top = ridge(rng, level, tall, 1.6, rough=0.18, peaks=False)
        cover(canvas, top, ramp(np.clip((np.arange(HEIGHT)[:, None] - top) / (0.3 * HEIGHT), 0, 1), [(0, near), (1, far)]))
    return canvas


def main():
    out = pathlib.Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    rng = np.random.default_rng(1)
    for name, paint in (("lake", lake), ("aurora", aurora), ("dunes", dunes)):
        canvas = paint() + rng.normal(0, 0.006, (HEIGHT, WIDTH, 1))
        pixels = (np.clip(canvas, 0, 1) * 255).astype("uint8").tobytes()
        subprocess.run(["magick", "-size", f"{WIDTH}x{HEIGHT}", "-depth", "8", "rgb:-", "-quality", "92",
                        str(out / f"{name}.jpg")], input=pixels, check=True)


if __name__ == "__main__":
    main()
