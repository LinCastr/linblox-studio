#!/usr/bin/env python3
"""Collects the app's texts into lang/*/LC_MESSAGES/linblox-studio.po, keeping what is translated.

With --check nothing is written: it fails if a file is out of date, or if a translation lost a {}.
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
STRING = r'"((?:[^"\\]|\\.)*)"'
SLINT = re.compile(r"@tr\(\s*" + STRING)
RUST = [
    re.compile(r"\b(?:t|tf|mark)\(\s*" + STRING),
    re.compile(r"\bshow_toast\(\s*&w,\s*" + STRING),
    re.compile(r"\bstage: " + STRING),
    re.compile(r"\bfinish_task_error\(\s*&(?:ui_)?weak,\s*" + STRING),
    re.compile(r"\bnotify\(\s*" + STRING + r",\s*(?:&|" + STRING + ")"),
]
# Errors that the window shows, in the files that raise them.
ERRORS = re.compile(r"(?:\.context|\bbail!)\(\s*" + STRING + r"\s*,?\s*\)")
WITH_ERRORS = {
    "check.rs",
    "editor.rs",
    "git.rs",
    "gui/history.rs",
    "gui/projects.rs",
    "history.rs",
    "new_project.rs",
    "rojo.rs",
    "wine.rs",
}
HEADER = '''msgid ""
msgstr ""
"Content-Type: text/plain; charset=UTF-8\\n"
"Content-Transfer-Encoding: 8bit\\n"
"Language: {language}\\n"
'''


def collect():
    found = {}
    for path in sorted((ROOT / "ui").glob("*.slint")):
        for match in SLINT.finditer(path.read_text()):
            found.setdefault(match[1], f"ui/{path.name}")
    for path in sorted((ROOT / "src").rglob("*.rs")):
        code = path.read_text().split("#[cfg(test)]")[0]
        shown = str(path.relative_to(ROOT / "src")) in WITH_ERRORS
        for pattern in RUST + [ERRORS] * shown:
            for match in pattern.finditer(code):
                for text in filter(None, match.groups()):
                    # A value written inside the braces is already part of the text when it is shown.
                    if re.search("[A-Za-z]{2}", text) and not re.search("{[a-z_]", text):
                        found.setdefault(text, str(path.relative_to(ROOT)))
    return found


def read(path):
    pairs = re.findall(rf"^msgid {STRING}\nmsgstr {STRING}$", path.read_text(), re.M)
    return {source: text for source, text in pairs if source}


def main():
    check = "--check" in sys.argv
    found = collect()
    failed = False
    for path in sorted((ROOT / "lang").glob("*/LC_MESSAGES/linblox-studio.po")):
        old = read(path)
        language = path.parent.parent.name
        contents = HEADER.format(language=language)
        for source, place in sorted(found.items(), key=lambda item: (item[1], item[0])):
            text = old.get(source, "")
            if text and text.count("{}") != source.count("{}"):
                print(f"{language}: wrong number of {{}} in: {source}")
                failed = True
            contents += f'\n#: {place}\nmsgid "{source}"\nmsgstr "{text}"\n'
        missing = sum(1 for source in found if not old.get(source))
        print(f"{language}: {len(found) - missing} of {len(found)} translated")
        if not check:
            path.write_text(contents)
        elif path.read_text() != contents:
            print(f"{language}: out of date, run scripts/translations.py")
            failed = True
    sys.exit(failed)


main()
