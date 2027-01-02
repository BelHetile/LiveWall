#!/usr/bin/env python3
"""Check every production Rust/Objective-C source tree against the embedded catalogs, without a Mac."""
from collections import Counter
from pathlib import Path
import plistlib
import re
import unittest
from xml.etree import ElementTree

ROOT = Path(__file__).resolve().parents[1]
TOKEN = re.compile(r'''(?://[^\n]*|/\*|(?:br|cr|r)(?P<hash>\#*)"[\s\S]*?"(?P=hash)|"(?:\\[\s\S]|[^"\\])*"|'(?:\\(?:u\{[0-9a-fA-F]+\}|x[0-9a-fA-F]{2}|.)|[^'\\\n])'|[a-zA-Z_]\w*|\s+|.)''')
PLACEHOLDER = re.compile(r'%%|%(?:(\d+)\$)?[lhzq]*([idu@s])')
CALLS = {'tr', 'trf', 'trp', 'NSLocalizedString'}


def tokens(source):
    at = 0
    while at < len(source):
        m = TOKEN.match(source, at)
        word, at = m[0], m.end()
        if word == '/*':
            level = 1
            while level:
                n = re.search(r'/\*|\*/', source[at:])
                if not n:
                    raise ValueError('unterminated block comment')
                at += n.end()
                level += 1 if n[0] == '/*' else -1
        elif not (word.startswith('//') or word.isspace()):
            yield word


def literal(s):
    if s.startswith('"') and s.endswith('"'):
        return re.sub(r'\\(?:u\{([0-9a-fA-F_]+)\}|x([0-9a-fA-F]{2})|(\n\s*)|(.))',
                      lambda m: chr(int(m[1].replace('_', ''), 16)) if m[1] else chr(int(m[2], 16)) if m[2]
                      else '' if m[3] else {'n': '\n', 't': '\t', 'r': '\r', '0': '\0'}.get(m[4], m[4]), s[1:-1])
    if re.match(r'^r#*"', s):
        count = s.index('"')
        return s[count + 1:-count]
    return None


def production_words(source):
    words = list(tokens(source))
    at = 0
    while at < len(words):
        if words[at:at + 7] == ['#', '[', 'cfg', '(', 'test', ')', ']']:
            end = at + 7
            while end < len(words) and words[end] not in ('{', ';'):
                end += 1
            if end < len(words) and words[end] == '{':
                level = 1
                end += 1
                while end < len(words) and level:
                    level += (words[end] == '{') - (words[end] == '}')
                    end += 1
                at = end
            else:
                at = end + 1
        else:
            yield words[at]
            at += 1


def strings(source):
    ws = list(production_words(source))
    all_literals = set()
    translated = set()
    for i, word in enumerate(ws):
        text = literal(word)
        if text is not None:
            all_literals.add(text)
            first = i - 1 if i and ws[i-1] == '@' else i
            if first >= 2 and ws[first-1] == '(' and ws[first-2] in CALLS:
                translated.add(text)
    return all_literals, translated


def calls(source):
    """The literals of production code, each with the name of the call it stands in."""
    ws = list(production_words(source))
    around = []
    for i, word in enumerate(ws):
        if word in {'(', '[', '{'}:
            around.append(ws[i - 2] if i > 1 and ws[i - 1] == '!' else ws[i - 1] if i else '')
        elif word in {')', ']', '}'}:
            around = around[:-1]
        elif literal(word) is not None:
            yield around[-1] if around else '', literal(word)


def inventory():
    sources = {}
    possible = set()
    # Do not let tests, example files or translations themselves supply evidence of usage.
    for crate in sorted((ROOT / 'crates').iterdir()):
        for p in sorted((crate / 'src').rglob('*')):
            if p.suffix not in {'.rs', '.m', '.mm'} or 'tests' in p.parts:
                continue
            literals, used = strings(p.read_text(encoding='utf-8'))
            possible.update(literals)
            sources[p.relative_to(ROOT).as_posix()] = used
    if not sources or 'crates/app/src/ui/desks.rs' not in sources:
        raise AssertionError('missing production sources')
    return sources, possible


def signature(text):
    implicit = 0
    result = Counter()
    for match in PLACEHOLDER.finditer(text):
        if match[0] == '%%':
            continue
        if not match[1]:
            implicit += 1
        result[int(match[1]) if match[1] else implicit, 'integer' if match[2] in 'idu' else 'text'] += 1
    return result


def resource(name):
    data = (ROOT / 'resources' / name).read_bytes()
    for node in ElementTree.fromstring(data).iter('dict'):
        keys = [k.text for k in node.findall('key')]
        if len(set(keys)) != len(keys):
            raise AssertionError(f'duplicate key in {name}')
    return plistlib.loads(data)


def no_producer(catalog, literals):
    remaining = set(catalog) - literals
    # The scene error enum formats these import reasons instead of storing complete literals.
    if '{0} is not supported' in literals:
        remaining -= {name + ' is not supported' for name in literals if name in {
            'a web wallpaper', 'an application wallpaper'}}
    # tr_error translates what stands before a detail, and around a name: "cannot import file: {error}".
    heads = {text.split(': ')[0] for text in literals}
    return remaining - heads - {re.sub(r'\{\w*\}', '%@', text) for text in heads}


class CatalogTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.sources, cls.possible = inventory()
        cls.ru = resource('ru.lproj/Localizable.strings')
        cls.plural = resource('ru.lproj/Localizable.stringsdict')

    def test_scanner_ignores_comments_tests_and_string_lookalikes_but_not_code_after_tests(self):
        src = r'''tr("first"); /* before /* tr("bad") */ after */
               let _ = r#"tr("bad")"#; // tr("bad")
               #[cfg(test)] mod tests { fn t() { tr("bad"); } }
               trf(
                  r##"new key"##, args); tr("lower\ncase");
               NSLocalizedString(@"native", nil);'''
        self.assertEqual(strings(src)[1], {'first', 'new key', 'lower\ncase', 'native'})

    def test_all_direct_calls_and_usage_descriptions(self):
        known = self.ru.keys() | self.plural.keys()
        errors = [(p, k) for p, keys in self.sources.items() for k in sorted(keys - known)]
        self.assertEqual(errors, [], errors)
        info = resource('Info.plist')
        localized = resource('ru.lproj/InfoPlist.strings')
        self.assertEqual({k for k in info if k.endswith('UsageDescription')}, localized.keys())
        self.assertTrue(all(localized[k] and localized[k] != info[k] for k in localized))

    def test_catalog_entries_have_a_production_source_or_plural_resource(self):
        plural_keys = self.plural.keys() | resource('en.lproj/Localizable.stringsdict').keys()
        unused = sorted(no_producer(self.ru.keys() | plural_keys, self.possible))
        self.assertEqual(unused, [], 'No production reference:\n' + '\n'.join(unused))
        made = {'active', 'cannot copy: {error}', '<{0}> is damaged: {1}'}
        self.assertEqual(no_producer({'obsolete', 'cannot copy', '<%@> is damaged'}, made), {'obsolete'})

    def test_texts_handed_to_the_windows_are_translated(self):
        # Not for people: the log, the compiler and errors nobody sees.
        inside = {'allow', 'debug', 'debug_assert', 'error', 'expect', 'format', 'info', 'other', 'trace', 'unreachable', 'warn'}
        known = self.ru.keys() | self.plural.keys()

        def unknown(source):
            return [text for call, text in calls(source)
                    if call not in inside and ' ' in text.strip() and re.search('[A-Za-z]{2}', text) and text not in known]

        self.assertEqual(unknown('menu_item(mtm, "as Columns", &[a]); warn!("no icon"); ns("Pause");'), ['as Columns'])
        missing = {path.relative_to(ROOT).as_posix(): unknown(path.read_text(encoding='utf-8'))
                   for path in sorted((ROOT / 'crates/app/src/ui').rglob('*.rs')) if not path.stem.endswith('stress')}
        self.assertEqual({path: texts for path, texts in missing.items() if texts}, {})

    def test_positional_placeholders_and_plural_branches(self):
        self.assertEqual(signature('%@ %ld %%'), signature('%2$ld %1$@ %%'))
        self.assertNotEqual(signature('%@ %ld'), signature('%1$ld %2$@'))
        for key, value in self.ru.items():
            self.assertTrue(value, key)
            self.assertEqual(signature(key), signature(value), key)
        en = resource('en.lproj/Localizable.stringsdict')
        # A locale may use a bare key where the other needs a plural rule.
        for catalog, forms in ((en, ('one', 'other')), (self.plural, ('one', 'few', 'many', 'other'))):
            for key, rule in catalog.items():
                for form in forms:
                    resolved = rule['NSStringLocalizedFormatKey']
                    for variable in re.findall(r'%#@([^@]+)@', resolved):
                        resolved = resolved.replace(f'%#@{variable}@', rule[variable][form])
                    self.assertEqual(signature(key), signature(resolved), (key, form))


if __name__ == '__main__':
    unittest.main()
