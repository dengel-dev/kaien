#!/usr/bin/env python3
"""Replay the published Debian arm64 transcript at 1x, including every wait."""
import argparse
import hashlib
import json
from pathlib import Path
import re

from PIL import Image, ImageDraw, ImageFont

MEDIA = Path(__file__).resolve().parents[1] / "docs/media"
SOURCE = MEDIA / "arm64-vps/debian-12"
WIDTH = 1100
HEIGHT = 600


def timeline():
    report = json.loads((SOURCE / "checks.json").read_text())
    cast = (SOURCE / "direct.cast").read_bytes()
    if hashlib.sha256(cast).hexdigest() != report["sha256"]["direct.cast"]:
        raise ValueError("Recording does not match the verified run")
    end = round(report["timing_seconds"] * 1000)
    events = []
    for row in cast.splitlines()[1:]:
        seconds, stream, output = json.loads(row)
        text = re.sub(r"\x1b\[[0-9;]*m", "", output).rstrip()
        if stream != "o" or not text.isprintable() or not text:
            raise ValueError("Expected one printable output line per event")
        events.append((round(seconds * 1000), text))

    # GIF stores centiseconds. Group adjacent updates closer than the
    # browser's 20 ms frame minimum. Never accumulate rounded delays.
    starts = set(range(0, end, 1000))
    starts.update(round(t / 10) * 10 for t, _ in events)
    ticks = []
    for t in sorted(starts):
        if ticks and t - ticks[-1] < 20:
            ticks[-1] = t
        else:
            ticks.append(t)
    if not events or ticks[0] != 0 or end - ticks[-1] < 20 or len(events) > 17:
        raise ValueError("Unexpected layout or timing for the Debian recording")
    return events, ticks, end


def render(events, now, end, font):
    image = Image.new("RGB", (WIDTH, HEIGHT), "#0d151e")
    draw = ImageDraw.Draw(image)
    draw.rectangle((0, 0, WIDTH, 56), fill="#192735")
    draw.text((26, 15), "Kaien   /   Debian 12   /   arm64", "#e7f2fd", font)
    draw.text((WIDTH-26, 15), f"1x    {now/1000:05.2f} / {end/1000:.2f} s",
              "#83e6ce", font, anchor="ra")
    phase = "Checking the fresh VPS"
    for i, (at, text) in enumerate(events):
        if round(at / 10) * 10 > now:
            break
        if text.startswith("$ curl") and "install.sh" in text:
            phase = "Installing Kaien"
        elif text.startswith("$ sudo kaien deploy"):
            phase = "Deploying the sample"
        elif text.startswith("Checking public TLS"):
            phase = "Checking public HTTPS"
        elif text.startswith("<title>"):
            phase = "VPS returned the expected page"
        if draw.textlength(text, font) > WIDTH - 52:
            raise ValueError("Use DejaVu Sans Mono to fit the recorded lines")
        color = "#8cd7ff" if text.startswith("$ ") else "#d2dfea"
        if text.startswith(("PASS", "Live:", "<title>")):
            color = "#83e6ce"
        draw.text((26, 72 + 27*i), text, color, font)
    draw.text((26, HEIGHT-53), phase, "#83e6ce", font)
    draw.rectangle((0, HEIGHT-6, WIDTH, HEIGHT), fill="#283a49")
    draw.rectangle((0, HEIGHT-6, round(WIDTH * now / end), HEIGHT), fill="#59d3b3")
    return image


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--font", default="DejaVuSansMono.ttf")
    parser.add_argument("--out", type=Path, default=MEDIA / "quickstart.gif")
    args = parser.parse_args()
    font = ImageFont.truetype(args.font, 20)
    events, ticks, end = timeline()
    delays = [b - a for a, b in zip(ticks, ticks[1:] + [end])]
    frames = (render(events, t, end, font) for t in ticks)
    next(frames).save(args.out, format="GIF", save_all=True, append_images=frames,
                      duration=delays, loop=0, disposal=1)
    with Image.open(args.out) as gif:
        for i, delay in enumerate(delays):
            gif.seek(i)
            if gif.info["duration"] != delay:
                raise ValueError(f"Incorrect playback delay at frame {i}")
        if gif.n_frames != len(delays):
            raise ValueError("Unexpected frame count")
    print(f"{args.out}: {len(delays)} frames, {end/1000:.2f} seconds at 1x")


if __name__ == "__main__":
    main()
