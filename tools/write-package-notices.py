"""Write notices for the binary's normal and build dependencies from Cargo metadata."""

import json
import re
import shutil
import subprocess
import sys
from pathlib import Path


LICENSE_NAME = re.compile(
    r"^(licen[cs]e|copyright|notice|copying|unlicen[cs]e|ofl|ufl)([._-]|$)", re.I
)


def main(output: Path) -> None:
    metadata = json.load(sys.stdin)
    desktop = next(
        p for p in metadata["packages"]
        if p["name"] == "windowdock-desktop" and p["source"] is None
    )
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    pending = [desktop["id"]]
    included = set()
    while pending:
        package = pending.pop()
        if package not in included:
            included.add(package)
            pending.extend(
                dep["pkg"] for dep in nodes[package]["deps"]
                if any(kind["kind"] != "dev" for kind in dep["dep_kinds"])
            )

    output.mkdir(parents=True, exist_ok=True)
    candidates = [
        p for p in metadata["packages"] if p["source"] and p["id"] in included
    ]
    with (output / "THIRD-PARTY-NOTICES.txt").open("w", encoding="utf-8") as notices:
        notices.write("WindowDock third-party notices\n")
        for package in sorted(candidates, key=lambda p: (p["name"], p["version"])):
            name, version = package["name"], package["version"]
            notices.write(f"\n{name} {version} — {package['license'] or 'see license text'}\n")
            notices.write(f"https://crates.io/crates/{name}/{version}\n")
            root = Path(package["manifest_path"]).resolve().parent
            licenses = {
                path.resolve()
                for path in root.rglob("*")
                if path.is_file()
                and (
                    LICENSE_NAME.match(path.name)
                    or (path.parent.name == "fonts" and path.suffix.lower() == ".txt")
                )
            }
            if package["license_file"]:
                licenses.add((root / package["license_file"]).resolve())
            for path in sorted(licenses):
                if not path.is_relative_to(root):
                    raise ValueError(f"{name} has a license file outside its package")
                notices.write(f"\n{path.relative_to(root)}\n")
                notices.write(path.read_text(encoding="utf-8", errors="replace") + "\n")

    sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
    docs = Path(sysroot) / "share" / "doc" / "rust"
    runtime = output / "rust-runtime-notices"
    runtime.mkdir()
    shutil.copyfile(docs / "COPYRIGHT-library.html", runtime / "COPYRIGHT-library.html")
    shutil.copytree(docs / "licenses", runtime / "licenses")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
