// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later

export const SERVICES = [
    {id: 'codex', title: 'Codex', tag: 'Codex'},
    {id: 'antigravity', title: 'Antigravity', tag: 'AG'},
    {id: 'claude', title: 'Claude', tag: 'Claude'},
    {id: 'zai', title: 'Z.ai', tag: 'GLM'},
];

export function fmtDur(secs) {
    if (secs <= 0)
        return 'now';
    const m = Math.floor(secs / 60);
    const h = Math.floor(m / 60);
    const d = Math.floor(h / 24);
    if (d >= 1)
        return `${d}d ${h % 24}h`;
    if (h >= 1)
        return `${h}h ${String(m % 60).padStart(2, '0')}m`;
    return m >= 1 ? `${m}m` : '<1m';
}

export const fmtAgo = secs => (secs < 60 ? 'just now' : `${fmtDur(secs)} ago`);

/** 40%+ ok, 15-39% warn, under 15% low. */
export const level = left => (left >= 40 ? 'ok' : left >= 15 ? 'warn' : 'low');
export const pct = v => `${Math.round(v)}%`;

export const isMain = w => w.name === '5h' || w.name === 'week';
export const needsSignIn = acc => /espial login/.test(acc.error ?? '');
export const plainError = text => text.replace(/: run `espial login [^`]+`/, '');
export const hasQuota = acc => !acc.error && acc.headroom !== null && acc.headroom !== undefined;
export const hasCachedQuota = acc => acc.headroom !== null && acc.headroom !== undefined;
export const resets = acc => (acc.perks ?? []).filter(p => p.kind === 'reset');
export const usableResets = acc => resets(acc).filter(p => p.usable !== false);

/** Pools in order: main pool (null) first, then named groups. */
export function pools(acc) {
    const out = [];
    for (const w of acc.windows ?? []) {
        const g = w.group ?? null;
        if (!out.includes(g))
            out.push(g);
    }
    return out.sort((a, b) => (a === null ? -1 : b === null ? 1 : 0));
}

export const windowOf = (acc, group, name) =>
    (acc.windows ?? []).find(w => (w.group ?? null) === group && w.name === name);

/** The pool with the most room (accounts with one pool: that one). */
export function bestPool(acc) {
    const left = g => {
        const vals = (acc.windows ?? [])
            .filter(w => (w.group ?? null) === g && isMain(w))
            .map(w => w.left_pct);
        return vals.length ? Math.min(...vals) : -1;
    };
    return pools(acc).sort((a, b) => left(b) - left(a))[0] ?? null;
}

/** "100/59%": the 5-hour and weekly quota left in an account's roomiest pool. */
export function panelNumbers(acc) {
    const g = bestPool(acc);
    const v = ['5h', 'week']
        .map(n => windowOf(acc, g, n))
        .filter(Boolean)
        .map(w => Math.round(w.left_pct));
    if (v.length)
        return `${v.join('/')}%`;
    return hasCachedQuota(acc) ? pct(acc.headroom) : '—';
}

/** Pick the best visible account for a service, falling back to cached numbers on transient errors. */
export function selectBestAccount(accounts) {
    return (
        accounts.filter(hasQuota).sort((a, b) => b.headroom - a.headroom)[0] ??
        accounts.filter(a => hasCachedQuota(a) && !needsSignIn(a)).sort((a, b) => b.headroom - a.headroom)[0] ??
        null
    );
}

/** Even-pace fraction remaining as % left. */
export function evenPace(w, now) {
    if (!w.resets_at || !w.window_mins)
        return null;
    const frac = (w.resets_at - now) / (w.window_mins * 60);
    return Math.max(0, Math.min(100, frac * 100));
}

/** Pure pace projection for a window. */
export function forecastStatus(w, now) {
    if (w.left_pct >= 99.5)
        return {kind: 'full'};
    if (w.left_pct <= 0)
        return {kind: 'empty', resetsAt: w.resets_at ?? null};
    if (!w.resets_at || !w.window_mins)
        return {kind: 'unknown'};
    const untilReset = w.resets_at - now;
    const elapsed = w.window_mins * 60 - untilReset;
    if (untilReset <= 0 || elapsed < 600)
        return {kind: 'unknown'};
    const secsLeft = w.left_pct / ((100 - w.left_pct) / elapsed);
    if (secsLeft >= untilReset)
        return {kind: 'lasts'};
    return {kind: 'depleting', emptyAt: Math.round(now + secsLeft)};
}
