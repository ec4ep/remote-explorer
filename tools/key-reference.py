#!/usr/bin/env python3
"""Independent Python Unicode keys; common assigned repertoire with pinned ICU data."""
import argparse
import pathlib
import random
import unicodedata as ud
import urllib.request

parser = argparse.ArgumentParser()
parser.add_argument('--out', type=pathlib.Path, required=True)
args = parser.parse_args()
url = 'https://www.unicode.org/Public/17.0.0/ucd/DerivedCoreProperties.txt'
with urllib.request.urlopen(url, timeout=45) as response:
    source = response.read().decode()
ranges = []
for line in source.splitlines():
    content = line.split('#')[0].strip()
    if not content:
        continue
    fields = [s.strip() for s in content.split(';')]
    if fields[1] == 'Default_Ignorable_Code_Point':
        ends = fields[0].split('..')
        ranges.append((int(ends[0], 16), int(ends[-1], 16)))

def key(text):
    folded = ud.normalize('NFD', text).casefold()
    extra = ''.join('i' if c == 'ı' else c for c in folded
                    if not any(lo <= ord(c) <= hi for lo, hi in ranges))
    return ud.normalize('NFC', extra)

rng = random.Random(4648)
assigned = [chr(i) for i in range(0x110000)
            if not 0xD800 <= i <= 0xDFFF and ud.category(chr(i)) != 'Cn']
cases = ['Straße', 'Ba\u0301o.TXT', 'Σςσ', 'ı', 'İ', 'a\u200db', '❤️']
cases.extend(c for c in assigned if key(c) != c)
cases.extend(''.join(rng.choices(assigned, k=6)) for _ in range(3000))
args.out.parent.mkdir(parents=True, exist_ok=True)
args.out.write_text(f'# Python UCD {ud.unidata_version}; DI Unicode 17.0.0\n' +
                    ''.join(s.encode().hex()+'\t'+key(s).encode().hex()+'\n'
                            for s in cases), encoding='utf-8')
print(f'{len(cases)} independent cases generated')
