#!/usr/bin/env python3
"""What macOS keeps about the pictures of the desktops, in short.

store.py                 prints it
store.py aerial ID       chooses a moving wallpaper of macOS for everything, linked with the screen saver
"""
import datetime
import os
import plistlib
import sys

path = os.path.expanduser('~/Library/Application Support/com.apple.wallpaper/Store/Index.plist')


def short(content):
    said = []
    for choice in content.get('Choices', []):
        try:
            configuration = plistlib.loads(choice['Configuration']) if choice.get('Configuration') else {}
        except Exception:
            configuration = len(choice['Configuration'])
        files = [str(one.get('relative', one))[-40:] if isinstance(one, dict) else str(one)[-40:] for one in choice.get('Files', [])]
        name = choice.get('Provider', '?').replace('com.apple.wallpaper.choice.', '')
        said.append(f'{name} {str(configuration)[-90:]} {files or ""}'.strip())
    return '; '.join(said) or 'no choice'


def entry(value):
    parts = [str(value.get('Type'))]
    for key in ('Linked', 'Desktop', 'Idle'):
        if key in value:
            parts.append(f'{key}: {short(value[key].get("Content", {}))}')
    return ' | '.join(parts)


def show():
    try:
        store = plistlib.load(open(path, 'rb'))
    except FileNotFoundError:
        print('  no store')
        return
    for key, value in store.items():
        if key == 'Displays':
            for name, one in value.items():
                print(f'  display {name[:4]}: {entry(one)}')
        elif key == 'Spaces':
            for name, one in value.items():
                if 'Default' in one:
                    print(f'  desktop {name[:4] or "first"}: {entry(one["Default"])}')
                for display, inner in one.get('Displays', {}).items():
                    print(f'  desktop {name[:4] or "first"} on {display[:4]}: {entry(inner)}')
        elif isinstance(value, dict):
            print(f'  {key}: {entry(value)}')
        else:
            print(f'  {key}: {str(value)[:80]}')


def aerial(asset):
    now = datetime.datetime.now(datetime.timezone.utc).replace(tzinfo=None)
    choice = {
        'Configuration': plistlib.dumps({'assetID': asset}, fmt=plistlib.FMT_BINARY),
        'Files': [],
        'Provider': 'com.apple.wallpaper.choice.aerials',
    }
    content = {'Choices': [choice], 'Shuffle': '$null', 'EncodedOptionValues': '$null'}
    everything = {'Type': 'linked', 'Linked': {'Content': content, 'LastSet': now, 'LastUse': now}}
    store = {'AllSpacesAndDisplays': everything, 'SystemDefault': everything, 'Displays': {}, 'Spaces': {}}
    os.makedirs(os.path.dirname(path), exist_ok=True)
    plistlib.dump(store, open(path, 'wb'), fmt=plistlib.FMT_BINARY)


if len(sys.argv) > 2 and sys.argv[1] == 'aerial':
    aerial(sys.argv[2])
else:
    show()
