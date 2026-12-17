#!/usr/bin/env python3
"""Write a script-free SVG replay of the same timed cast as the full-size GIF."""
from html import escape
from pathlib import Path
import runpy

renderer = runpy.run_path(str(Path(__file__).with_name("render-quickstart.py")))


def animate(attr, times, values, end):
    return (f'<animate attributeName="{attr}" calcMode="discrete" dur="{end}ms" '
            f'repeatCount="indefinite" keyTimes="{";".join(f"{t/end:.9f}" for t in times)}" '
            f'values="{";".join(values)}"/>')


def replay():
    events, ticks, end = renderer["timeline"]()
    svg = [
        '<svg xmlns="http://www.w3.org/2000/svg" width="1100" height="600" viewBox="0 0 1100 600">',
        '<title>Kaien on Debian 12 arm64, real-time terminal replay</title>',
        '<rect width="1100" height="600" fill="#0d151e"/>',
        '<rect width="1100" height="56" fill="#192735"/>',
        '<g font-family="monospace" font-size="20" fill="#e7f2fd" xml:space="preserve">',
        '<text x="26" y="34">Kaien   /   Debian 12   /   arm64</text>',
    ]

    def timed_text(text, x, y, color, start, stop):
        times, values = [0], ["1" if start == 0 else "0"]
        if start:
            times.append(start)
            values.append("1")
        if stop < end:
            times.append(stop)
            values.append("0")
        effect = animate("opacity", times, values, end) if len(times) > 1 else ""
        svg.append(f'<text x="{x}" y="{y}" fill="{color}" opacity="{values[0]}">'
                   f'{escape(text)}{effect}</text>')

    phases = [(0, "Checking the fresh VPS")]
    for i, (at, text) in enumerate(events):
        tick = next(t for t in ticks if t >= round(at / 10) * 10)
        color = "#8cd7ff" if text.startswith("$ ") else "#d2dfea"
        if text.startswith(("PASS", "Live:", "<title>")):
            color = "#83e6ce"
        timed_text(text, 26, 91 + 27*i, color, tick, end)
        if text.startswith("$ curl") and "install.sh" in text:
            phases.append((tick, "Installing Kaien"))
        elif text.startswith("$ sudo kaien deploy"):
            phases.append((tick, "Deploying the sample"))
        elif text.startswith("Checking public TLS"):
            phases.append((tick, "Checking public HTTPS"))
        elif text.startswith("<title>"):
            phases.append((tick, "VPS returned the expected page"))
    for (start, phase), stop in zip(phases, [t for t, _ in phases[1:]] + [end]):
        timed_text(phase, 26, 566, "#83e6ce", start, stop)
    for start, stop in zip(ticks, ticks[1:] + [end]):
        timed_text(f"1x    {start/1000:05.2f} / {end/1000:.2f} s", 810, 34, "#83e6ce", start, stop)
    svg.extend([
        '</g>',
        '<rect y="594" width="1100" height="6" fill="#283a49"/>',
        '<rect y="594" width="0" height="6" fill="#59d3b3">',
        animate("width", ticks, [str(round(1100 * t/end)) for t in ticks], end),
        '</rect></svg>',
    ])
    return "\n".join(svg) + "\n"


if __name__ == "__main__":
    (renderer["MEDIA"] / "quickstart.svg").write_text(replay())
