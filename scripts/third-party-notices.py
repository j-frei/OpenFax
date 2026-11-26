"""Collect the licensing material from the locked Cargo vendor directory."""

import shutil
import sys
import tomllib
from pathlib import Path


def is_notice(path: Path) -> bool:
    name = path.name.lower()
    return (
        name.startswith(("license", "licence", "notice", "copying", "copyright"))
        or "license" in name.split(".")[0].split("-")
        or name in {"ofl.txt", "ufl.txt", "hack-regular.txt"}
    )


def collect(vendor: Path, destination: Path) -> None:
    destination.mkdir(parents=True, exist_ok=True)
    index = [
        "OpenFax third-party notices",
        "",
        "This inventory covers both locked Cargo packages, including dependencies for",
        "other targets in their lockfiles. Each entry lists the upstream declaration.",
        "Additional asset notices, including those for fonts, are copied with it.",
        "The upstream directory supplies supplemental texts for shipped dependencies.",
        "The exact upstream sources and their original files are in the source bundle.",
        "",
    ]
    for crate in sorted(vendor.iterdir()):
        manifest = crate / "Cargo.toml"
        package = tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]
        declared = package.get("license") or package.get("license-file")
        if not declared:
            raise ValueError(f"Missing license declaration for {crate.name}")
        index.append(f"{package['name']} {package['version']} | {declared}")
        notices = {path for path in crate.rglob("*") if path.is_file() and is_notice(path)}
        if license_file := package.get("license-file"):
            path = crate / license_file
            if not path.resolve().is_relative_to(crate.resolve()) or not path.is_file():
                raise ValueError(f"Invalid license-file for {crate.name}: {license_file}")
            notices.add(path)
        for source in sorted(notices):
            relative = source.relative_to(vendor)
            target = destination / "cargo" / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, target)
            index.append(f"  cargo/{relative.as_posix()}")
        if not notices:
            index.append("  See upstream/README.md and the original source files.")
    (destination / "INDEX.txt").write_text("\n".join(index) + "\n", encoding="utf-8")


if __name__ == "__main__":
    collect(Path(sys.argv[1]), Path(sys.argv[2]))
