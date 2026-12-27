"""The fork's own script (FrancescoDT-me/hypertask), not the original's: settles the conflicts of a merge that are only
two additions in the same place.

Run after a `git merge` of the original's tag into `custom` that stopped, with merge.conflictStyle=diff3. Where the
fork only added lines to what the original had, those lines go into the original's new text, at the same place. Where
the fork changed or removed a line, the conflict stays, for a person to settle. What compiles and passes the tests
is still up to the build: this only decides where lines go.

Prints the files that still conflict, one a line, and ends with 1 when there are any.
`--self-test` checks the rule itself.
"""

import difflib
import json
import re
import subprocess
import sys

CONFLICT = re.compile(
    r"^<<<<<<< [^\n]*\n(.*?)^\|\|\|\|\|\|\| [^\n]*\n(.*?)^=======\r?\n(.*?)^>>>>>>> [^\n]*\n", re.S | re.M
)


def together(ours, base, theirs):
    """`theirs` with the lines `ours` adds to `base`; None when `ours` does anything else. Lists of lines."""
    added = []
    for kind, start, _, first, last in difflib.SequenceMatcher(None, base, ours, False).get_opcodes():
        if kind == "insert":
            added.append((start, ours[first:last]))
        elif kind != "equal":
            return None
    # where each line of the base is in the new text; a line that was changed is where its replacement begins
    places = {}
    for kind, start, end, first, last in difflib.SequenceMatcher(None, base, theirs, False).get_opcodes():
        for i in range(start, end + 1):
            places.setdefault(i, first + (i - start) if kind == "equal" else (first if i == start else last))
    out = list(theirs)
    for start, lines in reversed(added):
        at = places.get(start, 0)
        out[at:at] = lines
    return out


def settle(text):
    """The text with the conflicts of that kind settled, and how many are left."""
    left = 0

    def one(conflict):
        nonlocal left
        merged = together(*(side.splitlines(True) for side in conflict.groups()))
        if merged is None:
            left += 1
            return conflict.group(0)
        return "".join(merged)

    return CONFLICT.sub(one, text), left


def git(*args):
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True, encoding="utf-8").stdout


def main():
    unsettled = []
    stages = {}
    for entry in filter(None, git("ls-files", "-u", "-z").split("\0")):
        info, path = entry.split("\t", 1)
        stages.setdefault(path, set()).add(info.split()[2])
    for path, have in sorted(stages.items()):
        try:
            # a file one side removed or both created has no base to compare with
            if have != {"1", "2", "3"}:
                raise ValueError
            with open(path, encoding="utf-8", newline="") as f:
                text, left = settle(f.read())
            if left or "<<<<<<< " in text:
                raise ValueError
            if path.endswith(".json"):
                json.loads(text)
        except ValueError:  # also what is not text, or no longer JSON
            unsettled.append(path)
            continue
        with open(path, "w", encoding="utf-8", newline="") as f:
            f.write(text)
        git("add", "--", path)
    print("\n".join(unsettled))
    return 1 if unsettled else 0


def self_test():
    def conflict(ours, base, theirs, nl="\n"):
        lines = ["a", "<<<<<<< HEAD", *ours, "||||||| base", *base, "=======", *theirs, ">>>>>>> v9", "z", ""]
        return nl.join(lines)

    # two fields added in the same place
    assert settle(conflict(["ours"], [], ["theirs"])) == ("a\nours\ntheirs\nz\n", 0)
    # a line added before one the original changed, and after one it changed
    assert settle(conflict(["ours", "x"], ["x"], ["y", "w"])) == ("a\nours\ny\nw\nz\n", 0)
    assert settle(conflict(["x", "ours"], ["x"], ["y", "w"])) == ("a\ny\nw\nours\nz\n", 0)
    # between two lines that stay, with new ones around
    assert settle(conflict(["p", "ours", "q"], ["p", "q"], ["n", "p", "q", "m"]))[0] == "a\nn\np\nours\nq\nm\nz\n"
    # Windows line endings stay
    assert settle(conflict(["ours"], [], ["theirs"], "\r\n")) == ("a\r\nours\r\ntheirs\r\nz\r\n", 0)
    # a line of the original's changed or removed by the fork: not ours to settle, and left as it was
    for ours in (["X"], []):
        text = conflict(ours, ["x"], ["y"])
        assert settle(text) == (text, 1)
    # each conflict by itself
    mixed = conflict(["ours"], [], ["theirs"]) + conflict(["X"], ["x"], ["y"])
    assert settle(mixed) == ("a\nours\ntheirs\nz\n" + conflict(["X"], ["x"], ["y"]), 1)


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
    else:
        sys.exit(main())
