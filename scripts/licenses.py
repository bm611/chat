"""Print the licenses of every crate the Mac app is built from.

Their terms ask for this wherever the app is given away.
"""

import json
import pathlib
import subprocess

TARGET = "aarch64-apple-darwin"
NAMES = ("license", "licence", "copying", "notice", "unlicense")


def main() -> None:
    metadata = json.loads(
        subprocess.check_output(
            [
                "cargo", "metadata", "--locked", "--format-version", "1",
                "--filter-platform", TARGET,
            ]
        )
    )
    used = {node["id"] for node in metadata["resolve"]["nodes"]}
    own = set(metadata["workspace_members"])
    # Many crates share the same text, which is then printed once.
    crates_by_text: dict[str, list[str]] = {}
    for package in metadata["packages"]:
        if package["id"] not in used - own:
            continue
        crate = f"{package['name']} {package['version']} ({package['license']})"
        folder = pathlib.Path(package["manifest_path"]).parent
        texts = [
            path.read_text(encoding="utf-8", errors="replace").strip()
            for path in sorted(folder.iterdir())
            if path.is_file() and path.name.lower().startswith(NAMES)
        ]
        source = package["repository"] or f"https://crates.io/crates/{package['name']}"
        for text in texts or [f"No license file. See {source}"]:
            crates_by_text.setdefault(text, []).append(crate)
    for text, crates in crates_by_text.items():
        print("=" * 80, *crates, "", text, "", sep="\n")


if __name__ == "__main__":
    main()
