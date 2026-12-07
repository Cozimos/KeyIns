#!/usr/bin/env python3
"""Reference model of the LeanType glide decoder (Python mirror of leantype-glide/glide-core/src/engine.rs).

Three phases over the mmap-able trie:
  0  trie walk (Glissando feasibility): only words whose letters the swipe passes IN ORDER, starting and ending near the
     finger's down/up points, whose ideal length fits; each candidate gets Wisp's cheap bound (edges + length - frequency)
  1  monotonic letter-to-path alignment (Glissando stage 1) keeps a short list
  2  Wisp's exact scorer: letter-visit check + banded DTW with tolerance + personal style
Run `python3 glide_ref.py` for the same synthetic-swipe gate as Wisp's docs/gesture-eval.md.
"""
import math, os, struct, sys, random, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import lgd

R, RP = 24, 48
MAX_LETTERS, MAX_PROB, TOP, KEEP = 40, 300, 10, 16
MAX_DEPTH = 48


class Params:
    end_radius = 1.4; tolerance = 0.25; edge_penalty = 0.10; length_penalty = 0.30; prior_weight = 0.40
    min_length_ratio = 0.65; max_length_ratio = 1.60; visit_max = 1.5; visit_tolerance = 0.40; visit_weight = 0.30
    band_fraction = 0.20; context_weight = 0.08
    pass_slack = 0.25; max_expansions = 400_000; max_cands = 8000; phase0_keep = 500; phase1_keep = 100; align_weight = 0.12

    def copy(self):
        p = Params()
        p.__dict__.update(self.__dict__)
        return p


def base_letter(c):
    import unicodedata
    d = unicodedata.normalize("NFD", c)
    b = d[0]
    return b if b.isalpha() and b != c and ord(b) < 128 else None


class Engine:
    def __init__(self, dict_, codes, xs, ys, kw, kh):
        self.d = dict_
        self.params = Params()
        self.set_geometry(codes, xs, ys, kw, kh)
        # decode every node once for speed in Python
        n = dict_.n_nodes
        self.nodes = [dict_.node(i) for i in range(n)]
        self.last_stats = {}

    def set_geometry(self, codes, xs, ys, kw, kh):
        self.codes, self.x, self.y, self.kw, self.kh = codes, xs, ys, kw, kh
        n = len(codes)
        self.key = {c: i for i, c in enumerate(codes)}
        self.dm = [[math.hypot(xs[a] - xs[b], ys[a] - ys[b]) for b in range(n)] for a in range(n)]

    def key_of(self, cp):
        k = self.key.get(cp)
        if k is None:
            b = base_letter(chr(cp))
            if b:
                k = self.key.get(ord(b))
        return k

    # ------------------------------------------------------------------ decode
    def decode(self, xs, ys):
        hits = self._decode(xs, ys, ordered=True, widen=False)
        if not hits:
            hits = self._decode(xs, ys, ordered=True, widen=True)
        if not hits:
            hits = self._decode(xs, ys, ordered=False, widen=True)
        return hits

    def _decode(self, xs, ys, ordered, widen):
        p = self.params.copy()
        if widen:
            p.end_radius *= 1.7; p.visit_max *= 1.7; p.min_length_ratio *= 0.8; p.max_length_ratio *= 1.25
        kw = self.kw
        n = len(self.codes)
        pts = min(len(xs), len(ys), 512)
        if pts < 2:
            return []
        xs, ys = xs[:pts], ys[:pts]
        cum = [0.0]
        for i in range(1, pts):
            cum.append(cum[-1] + math.hypot(xs[i] - xs[i - 1], ys[i] - ys[i - 1]))
        trace_len = cum[-1]
        if trace_len < 1.2 * kw:
            return []
        ux, uy = resample(xs, ys, cum, R)
        px_, py_ = resample(xs, ys, cum, RP)
        sx, sy, ex, ey = xs[0], ys[0], xs[-1], ys[-1]
        max_d = p.end_radius * kw
        start_d, end_d, start_ok, end_ok, visit = [0.0] * n, [0.0] * n, [False] * n, [False] * n, [0.0] * n
        for a in range(n):
            start_d[a] = math.hypot(sx - self.x[a], sy - self.y[a]); end_d[a] = math.hypot(ex - self.x[a], ey - self.y[a])
            start_ok[a] = start_d[a] <= max_d; end_ok[a] = end_d[a] <= max_d
            best = min((ux[k] - self.x[a]) ** 2 + (uy[k] - self.y[a]) ** 2 for k in range(R))
            visit[a] = math.sqrt(best) / kw
        radius = (p.visit_max + p.pass_slack) * kw
        nxt = []
        for a in range(n):
            row = [RP] * (RP + 1)
            for i in range(RP - 1, -1, -1):
                row[i] = i if math.hypot(px_[i] - self.x[a], py_[i] - self.y[a]) <= radius else row[i + 1]
            nxt.append(row)
        max_tmpl = trace_len / (p.min_length_ratio)
        min_tmpl = trace_len / (p.max_length_ratio)
        # ---- phase 0: trie walk
        cands = []
        exp = [0]
        trunc = [False]
        path = [0] * MAX_LETTERS
        cl = [0.0] * MAX_LETTERS
        nodes = self.nodes

        def visit_node(nid, idx, m, depth):
            exp[0] += 1
            if exp[0] > p.max_expansions or len(cands) >= p.max_cands:
                trunc[0] = True
                return
            cp, first, wref, cnt, prob, mp, dep, term = nodes[nid]
            if term and m >= 2 and end_ok[path[m - 1]] and cl[m - 1] >= min_tmpl:
                cands.append((nid, tuple(path[:m]), cl[m - 1]))
            if depth >= MAX_DEPTH or cnt == 0:
                return
            for c in range(first, first + cnt):
                if trunc[0]:
                    return
                enter(c, idx, m, depth)

        def enter(cid, idx, m, depth):
            cp = nodes[cid][0]
            if cp == 39 or cp == 45:
                visit_node(cid, idx, m, depth + 1); return
            k = self.key_of(cp)
            if k is None:
                return
            if m == 0:
                if not start_ok[k] or visit[k] > p.visit_max:
                    return
                path[0] = k; cl[0] = 0.0
                visit_node(cid, 0, 1, depth + 1); return
            last = path[m - 1]
            if k == last:
                visit_node(cid, idx, m, depth + 1); return
            if m >= MAX_LETTERS or visit[k] > p.visit_max:
                return
            nl = cl[m - 1] + self.dm[last][k]
            if nl > max_tmpl:
                return
            j = nxt[k][idx] if ordered else nxt[k][0]
            if j >= RP:
                return
            path[m] = k; cl[m] = nl
            visit_node(cid, j if ordered else idx, m + 1, depth + 1)

        r0, f0, _, c0, *_ = nodes[0]
        for c in range(f0, f0 + c0):
            enter(c, 0, 0, 0)
        n0 = len(cands)
        # bound (Wisp's `fixed`)
        scored = []
        for nid, keys, tmpl in cands:
            prob = nodes[nid][4]
            ratio = trace_len / tmpl
            fixed = self.edge_len(p, ratio, start_d[keys[0]], end_d[keys[-1]]) - p.prior_weight * min(prob, MAX_PROB) / 255
            scored.append((fixed, nid, keys, tmpl))
        scored.sort(key=lambda t: t[0])
        scored = scored[:p.phase0_keep]
        # ---- phase 1: alignment
        pk = [(px_[i] / kw, py_[i] / kw) for i in range(RP)]
        s1 = []
        for fixed, nid, keys, tmpl in scored:
            al = min(self.align(keys, pk), 16.0)
            s1.append((fixed + p.align_weight * al, fixed, nid, keys, tmpl))
        s1.sort(key=lambda t: t[0])
        s1 = s1[:p.phase1_keep]
        # ---- phase 2: Wisp exact
        hits = []
        for _, fixed, nid, keys, tmpl in s1:
            m = len(keys)
            cost = self.exact(p, keys, tmpl, fixed, trace_len, ux, uy, hits)
            if cost is None:
                continue
            hits.append((cost, nid))
            hits.sort()
            del hits[KEEP:]
        self.last_stats = dict(expansions=exp[0], truncated=trunc[0], walked=n0, after0=len(scored), after1=len(s1))
        return hits

    def edge_len(self, p, ratio, sd, ed):
        kw = self.kw
        return p.edge_penalty * (max(sd / kw - 0.5, 0) + max(ed / kw - 0.5, 0)) + p.length_penalty * abs(math.log(ratio))

    def align(self, keys, pk):
        INF = 1e30
        kw = self.kw
        n = len(pk)
        lx = [self.x[k] / kw for k in keys]; ly = [self.y[k] / kw for k in keys]
        prev = [INF] * n
        for i in range(n // 4 + 1):
            d = (lx[0] - pk[i][0]) ** 2 + (ly[0] - pk[i][1]) ** 2
            prev[i] = d + i * 0.01
        for l in range(1, len(keys)):
            cur = [INF] * n
            best = INF
            for i in range(n):
                if prev[i] < best:
                    best = prev[i]
                if best < INF:
                    cur[i] = best + (lx[l] - pk[i][0]) ** 2 + (ly[l] - pk[i][1]) ** 2
            prev = cur
        tail = n - 1 - n // 6
        return min(prev[tail:]) / len(keys)

    def exact(self, p, keys, tmpl, fixed, trace_len, ux, uy, hits):
        kw = self.kw
        full = len(hits) == KEEP
        worst = hits[-1][0] if hits else 1e30
        if full and fixed >= worst:
            return None
        m = len(keys)
        # visit cost
        s = 0.0
        for k in keys:
            d = self.visit_d[k] if False else None
        return self._exact2(p, keys, tmpl, fixed, ux, uy, full, worst)

    def _exact2(self, p, keys, tmpl, fixed, ux, uy, full, worst):
        kw = self.kw
        m = len(keys)
        vs = 0.0
        for k in keys:
            d = min(math.hypot(ux[i] - self.x[k], uy[i] - self.y[k]) for i in range(R)) / kw
            if d > p.visit_max:
                return None
            e = d - p.visit_tolerance
            if e > 0:
                vs += e
        known = fixed + p.visit_weight * vs / m
        if full and known >= worst:
            return None
        abandon = (worst - known) * (2 * R) if full else 1e9
        cum = [0.0]
        for i in range(1, m):
            cum.append(cum[-1] + self.dm[keys[i - 1]][keys[i]])
        tl = cum[-1]
        tx, ty = [], []
        seg = 0
        for k in range(R):
            target = tl * k / (R - 1)
            while seg < m - 2 and cum[seg + 1] < target:
                seg += 1
            sl = cum[seg + 1] - cum[seg]
            t = min(max((target - cum[seg]) / sl, 0.0), 1.0) if sl > 0 else 0.0
            a, b = keys[seg], keys[seg + 1]
            tx.append(self.x[a] + (self.x[b] - self.x[a]) * t); ty.append(self.y[a] + (self.y[b] - self.y[a]) * t)
        band = max(int(R * p.band_fraction), 3)
        INF = 1e9
        prev = [INF] * (R + 1); prev[0] = 0.0
        for i in range(1, R + 1):
            cur = [INF] * (R + 1)
            lo, hi = max(i - band, 1), min(i + band, R)
            rmin = INF
            for j in range(lo, hi + 1):
                c = max(math.hypot(ux[i - 1] - tx[j - 1], uy[i - 1] - ty[j - 1]) / kw - p.tolerance, 0.0)
                v = min(prev[j - 1], prev[j], cur[j - 1]) + c
                cur[j] = v
                if v < rmin:
                    rmin = v
            if rmin >= abandon:
                return None
            prev = cur
        return known + prev[R] / (2 * R)

    def word(self, nid):
        return self.d.word(nid)


def resample(xs, ys, cum, count):
    n = len(xs)
    total = cum[-1]
    ox, oy = [], []
    seg = 0
    for k in range(count):
        target = total * k / (count - 1)
        while seg < n - 2 and cum[seg + 1] < target:
            seg += 1
        sl = cum[seg + 1] - cum[seg]
        t = min(max((target - cum[seg]) / sl, 0.0), 1.0) if sl > 0 else 0.0
        ox.append(xs[seg] + (xs[seg + 1] - xs[seg]) * t); oy.append(ys[seg] + (ys[seg + 1] - ys[seg]) * t)
    return ox, oy


# ---------------------------------------------------------------------------- synthetic swipes (port of glide_eval.rs)
def qwerty():
    rows = ["qwertyuiop", "asdfghjkl", "zxcvbnm"]
    unit = (1080 - 16) / 10.0
    xs = [0.0] * 26; ys = [0.0] * 26
    offs = [0.0, 0.5, 1.5]
    for r, row in enumerate(rows):
        for i, ch in enumerate(row):
            a = ord(ch) - 97
            xs[a] = 8 + unit * (offs[r] + i + 0.5)
            ys[a] = 12 + 70 + 140 * r
    return [ord(c) for c in "abcdefghijklmnopqrstuvwxyz"], xs, ys, unit, 140.0


def generate(eng, rnd, letters, noise):
    v = []
    for l in letters:
        if not v or v[-1] != l:
            v.append(l)
    kw, kh = eng.kw, eng.kh
    g = rnd.gauss
    bx, by = g(0, 1) * 0.5 * noise * kw, g(0, 1) * 0.5 * 0.45 * noise * kh
    px = [eng.x[l] + bx + g(0, 1) * noise * kw for l in v]
    py = [eng.y[l] + by + g(0, 1) * 0.45 * noise * kh for l in v]
    n = len(v)
    dense = [(px[0], py[0])]
    cx, cy = px[0], py[0]
    h = math.hypot

    def line(x0, y0, x1, y1):
        steps = max(int(h(x1 - x0, y1 - y0) / 4.0), 2)
        for s in range(1, steps + 1):
            t = s / steps
            dense.append((x0 + (x1 - x0) * t, y0 + (y1 - y0) * t))
    for i in range(1, n - 1):
        lp, ln = h(px[i] - px[i - 1], py[i] - py[i - 1]), h(px[i + 1] - px[i], py[i + 1] - py[i])
        r = min((0.10 + rnd.random() * 0.40) * kw, 0.45 * lp, 0.45 * ln)
        ex, ey = px[i] - (px[i] - px[i - 1]) / max(lp, 1e-3) * r, py[i] - (py[i] - py[i - 1]) / max(lp, 1e-3) * r
        ox, oy = px[i] + (px[i + 1] - px[i]) / max(ln, 1e-3) * r, py[i] + (py[i + 1] - py[i]) / max(ln, 1e-3) * r
        line(cx, cy, ex, ey)
        steps = max(int((h(px[i] - ex, py[i] - ey) + h(ox - px[i], oy - py[i])) / 4.0), 4)
        for s in range(1, steps + 1):
            t, u = s / steps, 1 - s / steps
            dense.append((u * u * ex + 2 * u * t * px[i] + t * t * ox, u * u * ey + 2 * u * t * py[i] + t * t * oy))
        cx, cy = ox, oy
    line(cx, cy, px[n - 1], py[n - 1])
    xs, ys = [dense[0][0]], [dense[0][1]]
    acc, nxt = 0.0, 0.0
    for i in range(1, len(dense)):
        if len(xs) >= 399:
            break
        acc += h(dense[i][0] - dense[i - 1][0], dense[i][1] - dense[i - 1][1])
        if acc >= nxt:
            xs.append(dense[i][0] + g(0, 1) * 0.04 * kw); ys.append(dense[i][1] + g(0, 1) * 0.04 * kh)
            nxt = acc + max(2.0, (0.06 + rnd.random() * 0.12) * kw)
    xs.append(dense[-1][0]); ys.append(dense[-1][1])
    return xs, ys


def gate(path_lgd, wordlist, trials=300, seed=42, noises=(0.15, 0.30, 0.45)):
    d = lgd.Lgd(open(path_lgd, "rb").read())
    codes, xs, ys, kw, kh = qwerty()
    eng = Engine(d, codes, xs, ys, kw, kh)
    words = [(w, p) for w, p in lgd.read_tsv(wordlist)]
    elig = []
    for w, p in words:
        kd = lgd.norm_key(w)
        if not kd:
            continue
        letters = [ord(c) - 97 for c in kd[0] if "a" <= c <= "z"]
        if len(letters) != len([c for c in kd[0] if c.isalpha()]) or len(letters) < 3:
            continue
        elig.append((kd[1], p, letters))
    cum, tot = [], 0.0
    for _, p, _ in elig:
        tot += math.exp(0.06 * p)
        cum.append(tot)
    import bisect
    for noise in noises:
        rnd = random.Random(seed)
        pick = random.Random(seed ^ 77)
        h1 = h3 = 0
        times = []
        trunc = 0
        w0 = w1 = 0
        for _ in range(trials):
            r = pick.random() * tot
            i = min(bisect.bisect_left(cum, r), len(elig) - 1)
            word, _, letters = elig[i]
            sx, sy = generate(eng, rnd, letters, noise)
            t = time.time()
            hits = eng.decode(sx, sy)
            times.append(time.time() - t)
            words_ = [eng.word(nid) for _, nid in hits]
            seen, out = set(), []
            for w_ in words_:
                k = w_.lower()
                if k not in seen:
                    seen.add(k); out.append(w_)
            rank = out.index(word) if word in out else 99
            h1 += rank == 0; h3 += rank < 3
            trunc += eng.last_stats.get("truncated", False)
            w0 += eng.last_stats.get("walked", 0); w1 += eng.last_stats.get("expansions", 0)
        times.sort()
        print("noise=%.2f top1=%.1f%% top3=%.1f%%  p50=%.0fms p95=%.0fms  truncated=%d  avg walked=%d avg expansions=%d" % (
            noise, 100 * h1 / trials, 100 * h3 / trials, 1000 * times[len(times) // 2], 1000 * times[int(len(times) * .95)], trunc, w0 // trials, w1 // trials))
        sys.stdout.flush()


if __name__ == "__main__":
    W = os.environ.get("WORDS", "/home/claude/wisp_1/app/src/main/assets/wordlists/en_US.tsv")
    gate(os.environ.get("LGD", "/tmp/en_US.lgd"), W, trials=int(os.environ.get("TRIALS", "200")))
