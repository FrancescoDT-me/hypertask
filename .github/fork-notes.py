"""The fork's own script (FrancescoDT-me/hypertask), not the original's: prints the notes of one release of the fork,
from FORK_CHANGELOG.md. Usage: python .github/fork-notes.py 0.3.2-fork.8

"Update the fork" moves the same revision onto a newer HyperTask by itself, with no section of its own in the changelog:
its notes say so. A revision that no section names is an error: it was forgotten.
`--self-test` checks the rule itself.
"""

import pathlib
import re
import sys


def notes(changelog, version):
    sections = {}
    for part in re.split(r"^## ", changelog, flags=re.M)[1:]:
        head, _, body = part.partition("\n")
        sections[head.split()[0]] = body.strip()
    if sections.get(version):
        return sections[version]
    base, _, revision = version.rpartition("-fork.")
    if any(name.endswith(f"-fork.{revision}") for name in sections):
        link = f"https://github.com/gelenmedya/hypertask/releases/tag/v{base}"
        return f"- Now on HyperTask {base}. What is new there: {link}"
    sys.exit(f"FORK_CHANGELOG.md has no section for {version}")


def self_test():
    text = "# Title\r\n\n## 0.3.2-fork.8 - 2026-12-27\n\n### Added\n- new\n- more\n\n## 0.3.1-fork.4\n\n- old\n".replace("\r\n", "\n")
    assert notes(text, "0.3.2-fork.8") == "### Added\n- new\n- more"
    assert notes(text, "0.3.1-fork.4") == "- old"
    assert notes(text, "0.4.0-fork.8").startswith("- Now on HyperTask 0.4.0")
    for missing in ("0.3.2-fork.9", "0.3.2-fork.80"):
        try:
            notes(text, missing)
        except SystemExit:
            continue
        raise AssertionError(missing)


if __name__ == "__main__":
    if sys.argv[1] == "--self-test":
        self_test()
    else:
        sys.stdout.reconfigure(encoding="utf-8", newline="\n")
        print(notes(pathlib.Path("FORK_CHANGELOG.md").read_text(encoding="utf-8"), sys.argv[1]))
