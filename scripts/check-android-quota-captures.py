#!/usr/bin/env python3
"""Check the Gallery quota-acceptance fault captures from a physical Android device."""

import argparse
from pathlib import Path
from xml.etree import ElementTree

from android_capture import bounds, screenshot


def reading(path, track):
    width, height, rgb = screenshot(path)
    left, right = track
    accent, neutral = bytes.fromhex('4c5c92'), bytes.fromhex('767680')
    for y in range(int(height * .15), int(height * .9)):
        row = rgb[3 * (y * width + left):3 * (y * width + right)]
        color = row[:3]
        if color in (accent, neutral):
            fill = sum(row[x:x + 3] == color for x in range(0, len(row), 3))
            if .24 < fill / (right - left) < .29:
                return y, color == neutral
    raise ValueError(f'{path}: expected visible 26% progress')


def nodes(path):
    return [node.attrib for node in ElementTree.parse(path).iter('node')]


def refresh_stability(captures):
    source = nodes(captures / '06-pre-refresh.xml')
    line = next(index for index, node in enumerate(source) if node['text'] == '26%')
    meter = next(node for node in source[line:] if node['class'].endswith('ProgressBar'))
    left, _, right, _ = bounds(meter)
    track = left + 2, right - 9
    first = [reading(frame, track) for frame in sorted((captures / 'refresh-first-frames').glob('*.png'))]
    retry = [reading(frame, track) for frame in sorted((captures / 'refresh-second-frames').glob('*.png'))]
    positions = [y for y, _ in first + retry]
    stable = (len(first) >= 4 and len(retry) >= 4 and not first[0][1]
              and first[-1][1] and all(neutral for _, neutral in retry)
              and max(positions) - min(positions) <= 2)
    return stable, f'first={first}, retry={retry}'


def group_tracks(captures):
    """Windows of one account share one layout: their tracks have equal left and right edges,
    whatever each reading is (0% and 100% included)."""
    checked, bad = 0, []
    for file in sorted(captures.glob('*.xml')):
        bars = [bounds(node) for node in nodes(file) if node['class'].endswith('ProgressBar')]
        group = []
        for bar in bars + [None]:
            if bar and group and bar[1] - group[-1][3] < 160:
                group.append(bar)
                continue
            if len(group) > 1:
                checked += 1
                edges = [(left, right) for left, _, right, _ in group]
                if len(set(edges)) != 1:
                    bad.append(f'{file.name}: {edges}')
            group = [bar] if bar else []
    if not checked:
        raise ValueError('no capture shows two tracks of one account')
    return not bad, f'{checked} groups, mismatched={bad}'


def account_origins(captures):
    top = ' '.join(node['text'] for node in nodes(captures / '03-light-account-top.xml'))
    bottom = ' '.join(node['text'] for node in nodes(captures / '05-light-account-bottom.xml'))
    login, managed = '代理登录账户' in top, '提供商账户' in bottom
    return login and managed, f'agent sign-in={login}, provider={managed}'


def compact_time_rows(captures):
    entries = nodes(captures / '03-light-account-top.xml')
    texts = [node['text'] for node in entries]
    compact = '已用 26%' not in texts and '26%' in texts
    timed = any(text.startswith('已过 ') and ' / ' in text and text.endswith(' 小时') for text in texts)
    return compact and timed, f'compact={compact}, timed={timed}'


def exhausted_track(captures):
    file = captures / '12-dark-risks-remaining.xml'
    entries = nodes(file)
    limit = next(i for i, node in enumerate(entries) if '已耗尽' in node['text'])
    left, top, right, bottom = bounds(next(node for node in reversed(entries[:limit]) if node['class'].endswith('ProgressBar')))
    width, _, rgb = screenshot(file.with_suffix('.png'))
    red = bytes.fromhex('f2b8b5')
    coverage = max(sum(rgb[3 * (y * width + x):3 * (y * width + x) + 3] == red
                       for x in range(left, right)) for y in range(top, bottom)) / (right - left)
    return coverage >= .8, f'red track span with 0% fill = {coverage:.1%}'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('captures', type=Path)
    options = parser.parse_args()
    failed = False
    for check in (refresh_stability, group_tracks, account_origins, compact_time_rows, exhausted_track):
        try:
            passed, detail = check(options.captures)
        except (ValueError, StopIteration) as error:
            passed, detail = False, f'fixture observation missing ({error})'
        print(f'{"PASS" if passed else "FAIL"} {check.__name__}: {detail}')
        failed |= not passed
    raise SystemExit(int(failed))


if __name__ == '__main__':
    main()
