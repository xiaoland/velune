#!/usr/bin/env python3
"""Check the clients' shared catalogs, substitution slots and UI source strings."""

import json
import re
import unittest
from collections import Counter
from pathlib import Path

APP = Path(__file__).resolve().parents[1] / "app"
LITERAL = re.compile(r'"((?:\\.|[^"\\\n])*)"')
LOOKUP = re.compile(r'L10n\.[Tt]ext\(\s*(?=")')
ARGUMENT_TOKEN = re.compile(LITERAL.pattern + r'|//[^\n]*|/\*.*?\*/|\S', re.DOTALL)
MARKUP = re.compile(r"\{local:Translate Source='([^']+)'\}")
SLOT = re.compile(r"\{(value|\d+)\}")
HAN = re.compile("[一-鿿]")
# Labels for protocol options and problem sources are looked up when displayed.
# A literal passed directly to a UI component must still use a lookup.
UI = re.compile(r"(?:\b(?:Text|TextField|Button|Section|Label|Picker|Menu|Toggle|"
                r"navigationTitle|accessibilityLabel|setAccessibilityLabel|SetName|"
                r"heading|button|note|section|label|row|item|popup|field)\(|"
                r"\b(?:title|text|toolTip|contentDescription|label|placeholderString|"
                r"Text|Header|Content|PlaceholderText|Title|ToolTip)\s*[:=])\s*$")


def catalog(language):
    def unique(entries):
        result = {}
        for key, value in entries:
            if key in result:
                raise ValueError(f"{language}: duplicate translation for {key!r}")
            result[key] = value
        return result

    path = APP / "i18n" / f"Velune-{language}.json"
    return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique)


def argument_count(source, start):
    """Count arguments after a literal key, skipping nested calls, strings and comments."""
    depth = count = 0
    after_comma = False
    for match in ARGUMENT_TOKEN.finditer(source, start):
        token = match[0]
        if token.startswith(("//", "/*")):
            continue
        if token == ")" and not depth:
            return count
        if after_comma:
            count += 1
            after_comma = False
        if token in "([{":
            depth += 1
        elif token in ")]}":
            depth -= 1
        elif token == "," and not depth:
            after_comma = True
    raise ValueError("Unterminated translation call")


def non_ui(path, line, value):
    # Language choices keep their own names in every interface language.
    if path.name in {"L10n.swift", "AppLanguage.kt", "GeneralPage.cs"} and value in {"简体中文", "繁體中文（台灣）"}:
        return True
    # Original spellings used by legacy peers, wire formats, and internal diagnostics.
    if value in {"（可选）", "本地命令：", r"\n请求 ID ", r"Pi 请求输入\n",
                 "会话已在编辑期间改变，请重新打开编辑后再发送", "开发 Mac"}:
        return True
    if path.name in {"KeyboardCommands.swift", "KeyboardShortcuts.swift", "PaletteItems.swift", "Commands.cs"}:
        return "[" in line  # search aliases
    if path.name == "MCPRelaySetup.swift" and "case " in line:
        return True  # accepted spellings in pasted settings
    return any(marker in line for marker in ("preconditionFailure(", "debugDescription:", "Logger("))


def production_sources():
    for root, pattern in [("mac", "**/*.swift"), ("ios", "Sources/**/*.swift"), ("windows", "*.cs"),
                          ("windows", "*.xaml"), ("android/app/src/main/kotlin", "**/*.kt")]:
        for path in (APP / root).glob(pattern):
            if {"Checks", "WorkspaceModelChecks"}.intersection(path.parts):
                continue
            if path.name in {"Preview.swift", "DeviceSettingsPreview.swift", "LibraryPreview.swift", "Acceptance.swift"}:
                continue
            source = path.read_text(encoding="utf-8")
            yield path.relative_to(APP), source


class ClientTranslations(unittest.TestCase):
    def test_languages_and_placeholders(self):
        english = catalog("en")
        taiwan = catalog("zh-Hant-TW")
        self.assertSetEqual(set(english), set(taiwan))
        for key in english:
            slots = SLOT.findall(key)
            if slots and slots != ["value"]:
                self.assertEqual(slots, [str(i) for i in range(len(slots))], key)
            if key.startswith("@diagnostic:"):
                self.assertTrue(slots and "value" not in slots, key)
                self.assertNotIn("}{", key)
            self.assertNotRegex(english[key], HAN, key)
            for translation in (english[key], taiwan[key]):
                self.assertNotIn("@diagnostic:", translation, key)
            for text in [key, english[key], taiwan[key]]:
                self.assertTrue(text.strip(), key)
                self.assertEqual(Counter(SLOT.findall(text)), Counter(slots), key)
                # {sessionId} is a literal example in the native viewer configuration.
                self.assertEqual(text.count("{sessionId}"), key.count("{sessionId}"), key)
                self.assertNotRegex(SLOT.sub("", text).replace("{sessionId}", ""), r"[{}]", key)

    def test_core_problem_templates(self):
        packages = APP.parent / "packages"
        templates = set()
        titles = (packages / "bindings/src/user_facing.rs").read_text(encoding="utf-8")
        templates.update(literal for literal in LITERAL.findall(titles) if HAN.search(literal))
        template_call = re.compile(r'LocalizedText::(?:new|plain)\(\s*' + LITERAL.pattern)
        transcript_call = re.compile(r'TranscriptSummaryPart::new\(\s*' + LITERAL.pattern)
        transcript_count = re.compile(r'counted\(\s*' + LITERAL.pattern + r',\s*' + LITERAL.pattern)
        field_call = re.compile(r'rejected_input\(\s*' + LITERAL.pattern)
        for path in packages.rglob("*.rs"):
            source = path.read_text(encoding="utf-8")
            templates.update(template_call.findall(source))
            templates.update(field_call.findall(source))
            if path.name == "work.rs" and path.parent.name == "transcript":
                templates.update(transcript_call.findall(source))
                for forms in transcript_count.findall(source):
                    templates.update(forms)
        for language in ("en", "zh-Hant-TW"):
            translations = catalog(language)
            self.assertEqual(templates - translations.keys(), set(), language)
            for key in templates:
                self.assertNotRegex(key, r"[·•]", key)
                self.assertNotRegex(translations[key], r"[·•]", key)

    def test_control_reason_diagnostic_templates(self):
        # These core reasons cross the wire as already formatted strings.
        # A regular template entry cannot match them through L10n.diagnostic.
        sources = (
            "application/src/local/submission.rs",
            "agent-runtime/src/native/codex/takeover/disk.rs",
        )
        format_call = re.compile(r'format!\(\s*' + LITERAL.pattern)
        field = re.compile(r"\{(?:\w+)?\}")
        templates = set()
        for path in sources:
            source = (APP.parent / "packages" / path).read_text(encoding="utf-8")
            for literal in format_call.findall(source):
                if HAN.search(literal) and field.search(literal):
                    indices = iter(range(len(field.findall(literal))))
                    templates.add("@diagnostic:" + field.sub(lambda _, indices=indices: "{" + str(next(indices)) + "}", literal))
        self.assertTrue(templates)
        for language in ("en", "zh-Hant-TW"):
            self.assertEqual(templates - catalog(language).keys(), set(), language)

    def test_embedded_diagram_labels(self):
        # The host supplies translated labels to the local WebKit page.
        for name in ("viewer.html", "viewer.js"):
            page = APP / "mac" / "Assets" / "Artifacts" / name
            self.assertNotRegex(page.read_text(encoding="utf-8"), HAN, name)

    def test_library_categories_are_distinct(self):
        # The Taiwanese catalog used to show the same title for instructions and commands.
        kinds = ("指令", "命令", "技能", "MCP 服务器", "子代理")
        for language in ("en", "zh-Hant-TW"):
            names = catalog(language)
            labels = [names[kind].strip().casefold() for kind in kinds]
            self.assertEqual(len(set(labels)), len(kinds), f"{language}: {dict(zip(kinds, labels, strict=True))}")

    def test_client_label_separators(self):
        """A status separator in a shared control or translation affects every row using it."""
        catalogs = [catalog(language) for language in ("en", "zh-Hant-TW")]
        # Markdown list markers and the parser for copied setup instructions belong to the content.
        content = {("MarkdownRendering.swift", "•"), ("TranscriptMarkdownParser.swift", "•"), ("Markdown.kt", "•"), ("MCPRelaySetup.swift", "-•")}
        problems = []
        for path, source in production_sources():
            if path.parts[0] not in {"mac", "ios", "android"} or "Debug" in path.parts:
                continue
            for n, line in enumerate(source.splitlines(), 1):
                if line.lstrip().startswith("//"):
                    continue
                for raw in LITERAL.findall(line):
                    if (path.name, raw) in content:
                        continue
                    for text in [raw, *(book.get(raw, "") for book in catalogs)]:
                        if re.search(r"[·•]", text):
                            problems.append(f"{path}:{n}: 不用点号拼接界面信息：{text!r}")
        self.assertFalse(problems, "\n" + "\n".join(problems))

    def test_literal_keys(self):
        translations = catalog("en")
        problems = []
        for path, source in production_sources():
            key_offsets = {call.end() for call in LOOKUP.finditer(source)}
            offset = 0
            for n, line in enumerate(source.splitlines(keepends=True), 1):
                start = offset
                offset += len(line)
                if line.lstrip().startswith("//"):
                    continue
                for match in LITERAL.finditer(line):
                    raw = match[1]
                    prefix = line[:match.start()]
                    direct = start + match.start() in key_offsets
                    markup = MARKUP.fullmatch(raw)
                    if not direct and not markup:
                        if not HAN.search(raw):
                            continue
                        if UI.search(prefix):
                            problems.append(f"{path}:{n}: use L10n for {raw!r}")
                        if non_ui(path, line, raw):
                            continue
                    try:
                        key = markup[1] if markup else json.loads(match[0])
                    except json.JSONDecodeError:
                        problems.append(f"{path}:{n}: interpolate via translation slots: {raw!r}")
                        continue
                    if key not in translations:
                        problems.append(f"{path}:{n}: missing {key!r}")
                    if direct or markup:
                        expected = len(SLOT.findall(key))
                        actual = argument_count(source, start + match.end()) if direct else 0
                        if actual != expected:
                            problems.append(f"{path}:{n}: {key!r} needs {expected} arguments, got {actual}")
        self.assertFalse(problems, "\n" + "\n".join(problems))


if __name__ == "__main__":
    unittest.main()
