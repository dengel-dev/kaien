#!/usr/bin/env python3
"""Stage self-contained crates without renaming workspace packages used by CI."""
import argparse
from pathlib import Path
import re
import shutil
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parents[1]
DESCRIPTIONS = {
    "kaien": "Self-hosted Docker deployments, HTTPS routing and private previews on Linux",
    "kaien-agent": "Fleet host agent for Kaien deployments",
    "kaien-agent-client": "Client for Kaien fleet agents",
    "kaien-api": "HTTP API for the Kaien deployment controller",
    "kaien-build": "Image builds and BuildKit integration for Kaien",
    "kaien-config": "Configuration and workload formats for Kaien",
    "kaien-dokploy-migrator": "Migration tool for moving Dokploy applications to Kaien",
    "kaien-mcp": "Embedded Model Context Protocol server for Kaien",
    "kaien-orchestrator": "Container deployment and lifecycle orchestration for Kaien",
    "kaien-proxy": "HTTP reverse proxy and routing for Kaien",
    "kaien-state": "Persistent state for the Kaien deployment controller",
    "kaien-tls": "Certificate management for Kaien HTTPS routes",
    "kaien-ui": "Embedded web dashboard for the Kaien deployment controller",
}


def stage(out):
    manifest = (ROOT / "Cargo.toml").read_text()
    version = tomllib.loads(manifest)["workspace"]["package"]["version"]
    if not (ROOT / "ui/build/index.html").is_file():
        raise SystemExit("Build ui/ before packaging")
    out.mkdir(parents=True, exist_ok=False)
    (out / "Cargo.toml").write_text(manifest.replace('homepage = "https://dengel.dev/dengel/kaien"',
                                                       'homepage = "https://kaien.dev"'))
    lock = (ROOT / "Cargo.lock").read_text().replace('name = "kaien-core"', 'name = "kaien"')
    (out / "Cargo.lock").write_text(lock)
    paths = subprocess.check_output(["git", "ls-files", "-z", "crates"], cwd=ROOT).decode()
    for path in filter(None, paths.split("\0")):
        (out / path).parent.mkdir(exist_ok=True, parents=True)
        shutil.copyfile(ROOT / path, out / path)
    for file in sorted(out.glob("crates/*/Cargo.toml")):
        folder = file.parent
        name = "kaien" if folder.name == "kaien-core" else folder.name
        text = file.read_text().replace('name = "kaien-core"', 'name = "kaien"')
        props = [f'description = "{DESCRIPTIONS[name]}"', 'readme = "README.md"']
        pkg = tomllib.loads(text)["package"]
        for key in ["repository", "homepage"]:
            if key not in pkg:
                props.append(f"{key}.workspace = true")
        text = text.replace("[package]", "[package]\n" + "\n".join(props))
        # Pin the complete internal set. A release must never mix controller revisions.
        def pinned(match):
            dep, spec = match.groups()
            if 'path = "../kaien-' not in spec:
                return match[0]
            spec = re.sub(r'version = "[^"]+", *', '', spec)
            return f'{dep} = {{ version = "={version}", {spec.strip()} }}'
        text = re.sub(r'^(kaien-[a-z-]+) = \{([^}]+)\}', pinned, text, flags=re.M)
        file.write_text(text)
        shutil.copyfile(ROOT / "LICENSE", folder / "LICENSE")
        intro = DESCRIPTIONS[name] + "."
        if name == "kaien":
            intro += f"""

On Linux, install the controller with `cargo install kaien --locked --version {version}`.
This installs the executable only. Docker, systemd setup, DNS and TLS configuration
are separate. The [verified installer](https://kaien.dev/#first-deploy) includes
service setup and the guided sample deployment. The controller serves the embedded
web dashboard and MCP listener. Keep administrative listeners on loopback."""
        elif not (folder / "src/main.rs").exists():
            intro += " This internal library follows the controller release cycle."
        (folder / "README.md").write_text(f"""# {name}

{intro}

[Kaien documentation](https://kaien.dev/docs) · [Canonical source on Dengel](https://git.dengel.dev/dengel/kaien) · [Issues](https://github.com/dengel-dev/kaien/issues)
""")
        # Include the same examples and icons as in the repository checkout.
        for rust in folder.rglob("*.rs"):
            def local_asset(match):
                macro, path = match.groups()
                asset = (ROOT / rust.relative_to(out).parent / path).resolve()
                rel = asset.relative_to(ROOT)
                if str(rel) != "kaien.example.toml" and rel.parent not in (Path("examples"), Path("ui/static")):
                    raise ValueError(f"unreviewed include {rel}")
                dest = folder / "assets" / rel
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(asset, dest)
                return f'{macro}(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/{rel}"))'
            code = re.sub(r'(include_(?:bytes|str)!)\("(\.\./[^"]+)"\)', local_asset, rust.read_text())
            if name == "kaien-ui":
                code = code.replace("../../ui/build", "dashboard").replace("ui/build/", "dashboard/")
                code = code.replace("Run `make build-ui` before `cargo build` to populate dashboard/.", "The published crate contains a prebuilt dashboard.")
            rust.write_text(code)
        if name == "kaien-ui":
            shutil.copytree(ROOT / "ui/build", folder / "dashboard")
    return out


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("destination", type=Path)
    stage(cli.parse_args().destination.resolve())
