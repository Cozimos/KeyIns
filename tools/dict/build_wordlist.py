#!/usr/bin/env python3
"""Turns word sources into the TSV that lgd.py / leantype-dictc compile.

  build_wordlist.py combined  en.combined  out/en        AOSP/HeliBoard/OpenBoard .combined wordlist (words + bigrams)
  build_wordlist.py text      corpus.txt   out/en        any plain text: words counted, frequencies scaled to 0-255, bigrams from adjacent words
  build_wordlist.py freq      list.txt     out/en        lines "word count" (or "word<TAB>count"), e.g. a frequency list

Writes out/en.words.tsv (word TAB 0-255) and out/en.bigrams.tsv (previous TAB next TAB frequency).
Then: python3 lgd.py --words out/en.words.tsv --bigrams out/en.bigrams.tsv --out en_US.lgd
"""
import math, re, sys, collections

KEEP_NEXT = 12


def scale(counts):
    top = math.log1p(max(counts.values()))
    return {w: max(1, round(255 * math.log1p(c) / top)) for w, c in counts.items()}


def combined(path):
    words, bigrams, cur = {}, [], None
    for line in open(path, encoding="utf-8"):
        line = line.strip()
        m = re.match(r"word=([^,]+),f=(\d+)(.*)", line)
        if m:
            cur = m.group(1)
            if "not_a_word=true" in m.group(3) or "possibly_offensive=true" in m.group(3):
                cur = None
                continue
            words[cur] = max(words.get(cur, 0), int(m.group(2)))
            continue
        m = re.match(r"bigram=([^,]+),f=(\d+)", line)
        if m and cur:
            bigrams.append((cur, m.group(1), int(m.group(2))))
    return words, bigrams


def text(path, min_count=2):
    c, pairs, prev = collections.Counter(), collections.Counter(), None
    for line in open(path, encoding="utf-8", errors="replace"):
        for w in re.findall(r"[^\W\d_]+(?:['\u2019-][^\W\d_]+)*", line):
            w = w.lower()
            c[w] += 1
            if prev:
                pairs[(prev, w)] += 1
            prev = w
        prev = None
    c = {w: n for w, n in c.items() if n >= min_count}
    follow = collections.defaultdict(list)
    for (a, b), n in pairs.items():
        if a in c and b in c and n >= 2:
            follow[a].append((n, b))
    big = [(a, b, n) for a, l in follow.items() for n, b in sorted(l, reverse=True)[:KEEP_NEXT]]
    return scale(c) if c else {}, big


def freq(path):
    c = {}
    for line in open(path, encoding="utf-8"):
        p = re.split(r"[\t ]+", line.strip())
        if len(p) >= 2 and p[1].replace(".", "", 1).isdigit():
            c[p[0]] = float(p[1])
    return (scale(c) if c else {}), []


def main(a):
    if len(a) != 3 or a[0] not in ("combined", "text", "freq"):
        print(__doc__)
        return 2
    words, bigrams = {"combined": combined, "text": text, "freq": freq}[a[0]](a[1])
    with open(a[2] + ".words.tsv", "w", encoding="utf-8") as f:
        for w, p in sorted(words.items()):
            f.write("%s\t%d\n" % (w, p))
    with open(a[2] + ".bigrams.tsv", "w", encoding="utf-8") as f:
        for p, n, v in bigrams:
            f.write("%s\t%s\t%d\n" % (p, n, v))
    print("%s.words.tsv: %d words, %s.bigrams.tsv: %d pairs" % (a[2], len(words), a[2], len(bigrams)))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
