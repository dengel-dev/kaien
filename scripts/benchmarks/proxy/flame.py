"""Generate a standalone SVG flame graph from profile_cpu.py's folded samples."""
import argparse
from collections import Counter
import html
from pathlib import Path
import zlib


def read_folded(lines):
    paths = Counter()
    for line in lines:
        frames, count = line.rstrip().rsplit(" ", 1)
        if int(count) <= 0 or not frames:
            raise ValueError("invalid folded sample")
        paths[tuple(frames.split(";"))] += int(count)
    if not paths:
        raise ValueError("missing samples")
    return paths


def render(paths, title):
    total = sum(paths.values())
    tree = {}
    for path, count in paths.items():
        branch = tree
        for symbol in path:
            node = branch.setdefault(symbol, [0, {}])
            node[0] += count
            branch = node[1]
    layers = []
    def visit(branch, start, depth):
        left = start
        for name, (count, children) in sorted(branch.items(), key=lambda item: -item[1][0]):
            width = count * 1560 / total
            if width >= 0.7:
                layers.append((depth, name, count, 20 + left * 1560 / total, width))
                visit(children, left, depth + 1)
            left += count
    visit(tree, 0, 0)
    height = 118 + 20 * (max((d for d, *_ in layers), default=0) + 1)
    parts = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1600 {height}" width="1600" height="{height}">',
             '<rect width="100%" height="100%" fill="#fbfbf8"/>',
             '<style>text{font:12px monospace;fill:#151711}g:hover rect{fill:#c9f227}</style>',
             f'<text x="20" y="36" style="font:bold 23px sans-serif">{html.escape(title)}</text>',
             f'<text x="20" y="63">{total:,} CPU samples. Width shows inclusive sample share. Kernel frames in blue. Hover for details.</text>']
    for depth, name, count, x, width in layers:
        y = height - 42 - 20 * depth
        hue = 202 if name.startswith("kernel ") else 12 + zlib.crc32(name.encode()) % 37
        color = f"hsl({hue},83%,74%)"
        tip = html.escape(f"{name} ({count:,} samples, {count / total:.2%})")
        parts.append(f'<g><title>{tip}</title><rect x="{x:.2f}" y="{y}" width="{width:.2f}" height="19" fill="{color}" stroke="#fff" stroke-width=".6"/>')
        n = int((width - 10) / 7.5)
        if n >= 4:
            label = name if len(name) <= n else name[:n-3] + "..."
            parts.append(f'<text x="{x+4:.2f}" y="{y+14}">{html.escape(label)}</text>')
        parts.append('</g>')
    return "\n".join(parts + ["</svg>"])


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("folded", type=Path)
    p.add_argument("title")
    p.add_argument("output", type=Path)
    args = p.parse_args()
    args.output.write_text(render(read_folded(args.folded.read_text().splitlines()), args.title))
