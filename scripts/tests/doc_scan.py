import subprocess, re, collections, os

root = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
out = subprocess.run(['git', 'ls-files', '-z', '*.md'], cwd=root, capture_output=True, check=True)
files = [f.decode('utf-8', 'surrogateescape') for f in out.stdout.split(b'\0') if f]

# Detection patterns (candidate bilingual constructs)
pats = {
    'inline_slash': re.compile(r'^[^一-鿿]*[一-鿿].*/\s*[A-Z][A-Za-z]'),
    'heading_both': re.compile(r'^#{1,6}\s[^一-鿿]*[一-鿿].*/.*[A-Za-z]'),
    'heading_eng': re.compile(r'^#{1,6}\s.*\b(English|英文)\b'),
    'heading_cn': re.compile(r'^#{1,6}\s.*(中文|Chinese|简体)'),
    'bold_pair': re.compile(r'\*\*.+?\*\*\s*/\s*\*\*'),
}

res = collections.defaultdict(dict)
for f in files:
    p = os.path.join(root, f)
    try:
        t = open(p, encoding='utf-8', errors='ignore').read()
    except OSError:
        continue
    hits = {}
    for k, rx in pats.items():
        n = sum(1 for l in t.split('\n') if rx.search(l))
        if n:
            hits[k] = n
    if hits:
        res[f] = hits

print('tracked md files:', len(files))
print('candidate bilingual files:', len(res))
print('total hits by pattern:', {k: sum(v.get(k, 0) for v in res.values()) for k in pats})
print('--- by top dir (candidate files)')
for k, v in collections.Counter(f.split('/')[0] for f in res).most_common(40):
    print(f'{v:5d} {k}')
print('--- root files')
for f in sorted(res):
    if '/' not in f:
        print('  ', f, res[f])
print('--- distribution of hits per file (top 40)')
for f, h in sorted(res.items(), key=lambda kv: -sum(kv[1].values()))[:40]:
    print(f'{sum(h.values()):5d} {f} {h}')
