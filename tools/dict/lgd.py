#!/usr/bin/env python3
"""LeanType swipe dictionary (LGD, magic LTGLD001): pure-Python builder, reader and checker.

Byte-for-byte the same format as the Rust compiler (leantype-glide/glide-core/src/dict.rs), so a dictionary compiled
here (e.g. in Termux without a Rust toolchain) loads in the keyboard exactly like one from `leantype-dictc`.

Layout, little-endian:
  header  32 B : magic[8], flags u32 (0), n_nodes u32, n_bigrams u32, n_words u32, strings_len u32, reserved u32
  nodes   20 B : cp u32, first_child u32, word_ref u32, child_count u16, prob u8, max_prob u8, max_depth u8, flags u8, pad[2]
                 node 0 = root. Children of a node are contiguous, sorted by cp, and always stored after their parent (BFS order).
  bigrams  8 B : prev_node u32, next_node u32, sorted by prev, then best follower first (rank = position)
  strings      : for each word: len u8 + UTF-8 display form (word_ref = offset)
"""
import struct, sys, math

MAGIC = b"LTGLD001"
HEADER, NODE, BIGRAM = 32, 20, 8
NONE = 0xFFFFFFFF
MAX_KEY_CHARS = 48
KEEP_NEXT = 12


def norm_char(c):
    if c in "\u2019\u02bc\u2018":
        return "'"
    low = c.lower()
    return low[0] if low else c


def norm_key(word):
    """(key, display) or None when the word cannot be swiped (digits, symbols, one letter...)."""
    w = word.strip()
    if not w or len(w.encode()) > 200:
        return None
    key, letters = [], 0
    for c in w:
        n = norm_char(c)
        if n.isalpha():
            letters += 1
        elif n not in ("'", "-"):
            return None
        key.append(n)
    if letters < 2 or len(key) > MAX_KEY_CHARS:
        return None
    return "".join(key), w


def build(words, bigrams=()):
    """words: iterable of (word, prob 1..255); bigrams: iterable of (prev, next, freq). Returns the file bytes."""
    best = {}
    for word, prob in words:
        prob = int(prob)
        if prob <= 0:
            continue
        prob = min(prob, 255)
        kd = norm_key(word)
        if kd is None:
            continue
        key, disp = kd
        cur = best.get(key)
        if cur is None or prob > cur[0] or (prob == cur[0] and disp == key and cur[1] != key):
            best[key] = (prob, disp)
    keys = sorted(best)  # code point order
    # arena trie; children are appended in ascending cp order because keys are sorted
    cp, first, last, nxt, parent = [0], [NONE], [NONE], [NONE], [NONE]
    prob_, wref, term = [0], [NONE], [False]
    maxp, depth = [0], [0]
    strings = bytearray()
    path, prev = [0], ""
    for key in keys:
        l = 0
        m = min(len(key), len(prev))
        while l < m and key[l] == prev[l]:
            l += 1
        del path[l + 1:]
        for ch in key[l:]:
            par = path[-1]
            i = len(cp)
            cp.append(ord(ch)); first.append(NONE); last.append(NONE); nxt.append(NONE); parent.append(par)
            prob_.append(0); wref.append(NONE); term.append(False); maxp.append(0); depth.append(0)
            if last[par] == NONE:
                first[par] = i
            else:
                nxt[last[par]] = i
            last[par] = i
            path.append(i)
        t = path[-1]
        p, disp = best[key]
        term[t] = True
        prob_[t] = p
        wref[t] = len(strings)
        d = disp.encode()
        strings.append(len(d))
        strings += d
        prev = key
    n = len(cp)
    for i in range(n - 1, 0, -1):
        mp = max(maxp[i], prob_[i] if term[i] else 0)
        maxp[i] = mp
        p = parent[i]
        if mp > maxp[p]:
            maxp[p] = mp
        if depth[i] + 1 > depth[p]:
            depth[p] = min(depth[i] + 1, 255)
    # BFS layout
    order = [0]
    rec = bytearray()
    final = {}
    head = 0
    while head < len(order):
        a = order[head]
        final[a] = head
        f = len(order)
        count = 0
        c = first[a]
        while c != NONE:
            order.append(c)
            count += 1
            c = nxt[c]
        assert count <= 0xFFFF
        rec += struct.pack("<IIIHBBBBH", cp[a], f if count else 0, wref[a] if term[a] else NONE, count,
                           prob_[a] if term[a] else 0, maxp[a], depth[a], 1 if term[a] else 0, 0)
        head += 1
    nodes = bytes(rec)
    n_words = len(keys)
    # bigrams
    term_node = {}
    # map key -> final node id by walking arena once more
    stack = [(0, "")]
    while stack:
        a, pre = stack.pop()
        if term[a]:
            term_node[pre] = final[a]
        c = first[a]
        while c != NONE:
            stack.append((c, pre + chr(cp[c])))
            c = nxt[c]
    recs = {}
    for pw, nw, f in bigrams:
        a, b = norm_key(pw), norm_key(nw)
        if not a or not b:
            continue
        pi, ni = term_node.get(a[0]), term_node.get(b[0])
        if pi is None or ni is None or pi == ni:
            continue
        f = int(f)
        if f > recs.get((pi, ni), -1):
            recs[(pi, ni)] = f
    rows = sorted(((p, -f, nn) for (p, nn), f in recs.items()))
    out, cnt, cur = [], 0, None
    for p, nf, nn in rows:
        if p != cur:
            cur, cnt = p, 0
        if cnt < KEEP_NEXT:
            out.append((p, nn))
            cnt += 1
    bg = b"".join(struct.pack("<II", p, nn) for p, nn in out)
    header = MAGIC + struct.pack("<IIIIII", 0, n, len(out), n_words, len(strings), 0)
    return header + nodes + bg + bytes(strings)


class Lgd:
    def __init__(self, data):
        if len(data) < HEADER or data[:8] != MAGIC:
            raise ValueError("not an LGD file")
        _, self.n_nodes, self.n_bigrams, self.n_words, self.slen = struct.unpack_from("<IIIII", data, 8)
        exp = HEADER + self.n_nodes * NODE + self.n_bigrams * BIGRAM + self.slen
        if exp != len(data) or self.n_nodes < 1:
            raise ValueError("bad size")
        self.d = data
        self.no = HEADER
        self.bo = self.no + self.n_nodes * NODE
        self.so = self.bo + self.n_bigrams * BIGRAM
        self.validate()

    def node(self, i):
        cp, first, wref, cnt, prob, mp, dep, fl, _ = struct.unpack_from("<IIIHBBBBH", self.d, self.no + i * NODE)
        return cp, first, wref, cnt, prob, mp, dep, bool(fl & 1)

    def word(self, i):
        wr = self.node(i)[2]
        o = self.so + wr
        return self.d[o + 1:o + 1 + self.d[o]].decode()

    def validate(self):
        for i in range(self.n_nodes):
            cp, first, wref, cnt, prob, mp, dep, term = self.node(i)
            if cnt and (first <= i or first + cnt > self.n_nodes):
                raise ValueError("bad child range at %d" % i)
            if term and (wref >= self.slen or wref + 1 + self.d[self.so + wref] > self.slen):
                raise ValueError("bad word ref at %d" % i)
        for j in range(self.n_bigrams):
            p, n = struct.unpack_from("<II", self.d, self.bo + j * BIGRAM)
            if p >= self.n_nodes or n >= self.n_nodes:
                raise ValueError("bad bigram")

    def find(self, key):
        cur = 0
        for ch in key:
            _, first, _, cnt, *_ = self.node(cur)
            lo, hi, c = 0, cnt, ord(ch)
            found = None
            while lo < hi:
                mid = (lo + hi) // 2
                v = self.node(first + mid)[0]
                if v == c:
                    found = first + mid
                    break
                if v < c:
                    lo = mid + 1
                else:
                    hi = mid
            if found is None:
                return None
            cur = found
        return cur if self.node(cur)[7] else None

    def words(self):
        stack = [(0, "")]
        while stack:
            a, pre = stack.pop()
            cp, first, wref, cnt, prob, mp, dep, term = self.node(a)
            if term:
                yield self.word(a), prob
            for c in range(first, first + cnt):
                stack.append((c, pre + chr(self.node(c)[0])))


def read_tsv(path, scale=True):
    rows = []
    with open(path, encoding="utf-8") as f:
        for line in f:
            parts = line.rstrip("\n").split("\t")
            if len(parts) < 2:
                continue
            try:
                rows.append((parts[0], float(parts[1])))
            except ValueError:
                continue
    if scale and rows and max(v for _, v in rows) > 255:
        top = math.log1p(max(v for _, v in rows))
        rows = [(w, max(1, round(255 * math.log1p(v) / top))) for w, v in rows]
    return [(w, int(v)) for w, v in rows]


def read_bigrams(path, ranks=False):
    """Third column is a frequency (higher = more likely) or, with ranks=True, a rank (0 = most likely follower)."""
    out = []
    if not path:
        return out
    with open(path, encoding="utf-8") as f:
        for line in f:
            p = line.rstrip("\n").split("\t")
            if len(p) >= 3:
                try:
                    v = int(float(p[2]))
                    out.append((p[0], p[1], 100000 - v if ranks else v))
                except ValueError:
                    pass
    return out


def main(argv):
    import argparse, os
    ap = argparse.ArgumentParser(description="Compile a word list into a LeanType swipe dictionary (.lgd)")
    ap.add_argument("--words", required=True, help="TSV: word<TAB>frequency (0-255, or raw counts: scaled logarithmically)")
    ap.add_argument("--bigrams", help="TSV: previous<TAB>next<TAB>rank-or-frequency (optional)")
    ap.add_argument("--bigram-ranks", action="store_true", help="3rd bigram column is a rank (0 = best follower), not a frequency")
    ap.add_argument("--out", required=True, help="output .lgd")
    ap.add_argument("--check", action="store_true", help="re-read and validate the output")
    a = ap.parse_args(argv)
    words = read_tsv(a.words)
    big = read_bigrams(a.bigrams, a.bigram_ranks)
    data = build(words, big)
    tmp = a.out + ".tmp"
    with open(tmp, "wb") as f:
        f.write(data)
    os.replace(tmp, a.out)
    d = Lgd(data) if a.check else None
    print("%s: %d words, %d nodes, %d bigrams, %d bytes" % (a.out, struct.unpack_from("<I", data, 20)[0],
          struct.unpack_from("<I", data, 12)[0], struct.unpack_from("<I", data, 16)[0], len(data)))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
