// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later

export const SERVICES = [
    {id: 'codex', title: 'Codex', tag: 'Codex', auth: 'cli'},
    {id: 'antigravity', title: 'Antigravity', tag: 'AG', auth: 'app'},
    {id: 'claude', title: 'Claude', tag: 'Claude', auth: 'cli'},
    {id: 'zai', title: 'Z.ai', tag: 'GLM', auth: 'keyring'},
    {id: 'openrouter', title: 'OpenRouter', tag: 'OR', auth: 'keyring'},
    {id: 'deepseek', title: 'DeepSeek', tag: 'DS', auth: 'keyring'},
    {id: 'kimi', title: 'Kimi', tag: 'Kimi', auth: 'keyring'},
    {id: 'custom', title: 'Custom', tag: 'Custom', auth: 'optional_keyring'},
];

function titleCaseId(id) {
    return String(id || 'Custom')
        .split(/[-_]+/)
        .filter(Boolean)
        .map(part => part[0].toUpperCase() + part.slice(1))
        .join(' ');
}

/**
 * Resolve provider metadata from CLI JSON (`data.providers`), falling back to
 * built-in `SERVICES`, and appending any unknown provider ids seen in `data.accounts`.
 */
export function resolveServices(data) {
    const out = [];
    const seen = new Set();
    const base = Array.isArray(data?.providers) && data.providers.length
        ? data.providers
        : SERVICES;

    for (const s of base) {
        if (!s?.id || seen.has(s.id))
            continue;
        seen.add(s.id);
        out.push({
            id: s.id,
            title: s.title || titleCaseId(s.id),
            tag: s.tag || titleCaseId(s.id).slice(0, 6),
            auth: s.auth || 'custom',
        });
    }
    for (const acc of data?.accounts ?? []) {
        const pid = acc?.provider;
        if (!pid || seen.has(pid))
            continue;
        seen.add(pid);
        const title = titleCaseId(pid);
        out.push({
            id: pid,
            title,
            tag: title.slice(0, 6),
            auth: 'custom',
        });
    }
    return out;
}

export function accountSourceLabel(acc, services = SERVICES) {
    const svc = services.find(s => s.id === acc?.provider);
    if (svc?.auth === 'app')
        return `${svc.title} app`;
    if (svc?.auth === 'keyring' || svc?.auth === 'optional_keyring')
        return 'API key';
    return acc?.shared ? 'App login' : 'Own login';
}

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

/** Tight relative age for pill badges: "just now", "12m ago", "3h ago", "4d ago". */
export function fmtAgoCompact(secs) {
    if (typeof secs !== 'number' || !Number.isFinite(secs) || secs < 60)
        return 'just now';
    if (secs < 3600)
        return `${Math.floor(secs / 60)}m ago`;
    if (secs < 86_400)
        return `${Math.floor(secs / 3600)}h ago`;
    return `${Math.floor(secs / 86_400)}d ago`;
}

/** Explain why an offline/remembered account shows cached or estimated-refilled quota. */
export function offlineEstimateInfo(acc, now, serviceTitle = 'App') {
    if (!acc?.offline)
        return null;
    const wins = (acc.windows ?? []).filter(isMain);
    const pool = wins.length ? wins : (acc.windows ?? []);
    const refilledWindows = pool.filter(w =>
        typeof w.detail === 'string' && w.detail.toLowerCase().includes('refilled')
    );
    const allRefilled = hasHeadroom(acc) && acc.headroom >= 99.5 && refilledWindows.length > 0;
    const partialRefilled = !allRefilled && refilledWindows.length > 0;
    const ageSecs = (typeof acc.updated_at === 'number' && Number.isFinite(acc.updated_at))
        ? Math.max(0, now - acc.updated_at)
        : null;
    const badge = ageSecs !== null ? `Cached ${fmtAgoCompact(ageSecs)}` : 'Cached';
    const refilledNames = [...new Set(refilledWindows.map(w => w.name))].join('/');
    let switchSummary;
    if (allRefilled)
        switchSummary = 'est. refilled';
    else if (partialRefilled)
        switchSummary = `${refilledNames} est. refilled`;
    else
        switchSummary = ageSecs !== null ? `cached ${fmtAgoCompact(ageSecs)}` : 'cached';

    let drawerExplanation;
    if (ageSecs === null) {
        drawerExplanation = `Not seen yet. Switch to this account in ${serviceTitle} once to populate quota.`;
    } else if (String(acc.offline).toLowerCase().includes('closed')) {
        drawerExplanation = `${serviceTitle} app is closed — estimated from last check ${fmtAgo(ageSecs)} + reset timers.`;
    } else {
        drawerExplanation = `Not open in ${serviceTitle} — estimated from last check ${fmtAgo(ageSecs)} + reset timers.`;
    }

    return {
        ageSecs,
        allRefilled,
        partialRefilled,
        refilledWindows: refilledWindows.map(w => w.name),
        badge,
        switchSummary,
        drawerExplanation,
    };
}

/** Return the most urgent depleting or empty main window for a live account. */
export function activeUrgency(acc, now) {
    if (!acc || acc.offline || acc.error)
        return null;
    const candidates = (acc.windows ?? []).filter(isMain);
    let best = null;
    for (const w of candidates) {
        const st = forecastStatus(w, now);
        if (st.kind !== 'empty' && st.kind !== 'depleting')
            continue;
        const entry = {
            kind: st.kind,
            windowName: w.name === '5h' ? '5-hour' : 'Weekly',
            shortWindow: w.name === '5h' ? '5h' : 'week',
            emptyAt: st.kind === 'depleting' ? st.emptyAt : null,
            resetsAt: w.resets_at ?? null,
            secsUntilEmpty: st.kind === 'depleting' ? st.emptyAt - now : 0,
            secsUntilReset: w.resets_at ? w.resets_at - now : null,
        };
        if (!best) {
            best = entry;
        } else if (entry.kind === 'empty' && best.kind !== 'empty') {
            best = entry;
        } else if (entry.kind === 'depleting' && best.kind === 'depleting' && entry.emptyAt < best.emptyAt) {
            best = entry;
        }
    }
    return best;
}

/** Structured switch recommendations for multi-account services. */
export function switchRecommendations(accounts, services, now) {
    const out = [];
    for (const s of services) {
        const seen = accounts.filter(a => a.provider === s.id && hasQuota(a) && hasHeadroom(a));
        if (seen.length < 2)
            continue;
        const best = [...seen].sort((a, b) => b.headroom - a.headroom)[0];
        const current = seen.find(a => a.in_app);
        if (!current || best === current || best.headroom < 15)
            continue;
        const urgency = activeUrgency(current, now);
        const clearlyRoomier = best.headroom >= current.headroom + 10;
        const urgentBetter = Boolean(urgency) && best.headroom > current.headroom;
        if (clearlyRoomier || urgentBetter) {
            out.push({
                service: s,
                best,
                current,
                offlineInfo: offlineEstimateInfo(best, now, s.title),
                urgency,
            });
        }
    }
    return out;
}

/** 40%+ ok, 15-39% warn, under 15% low. */
export const level = left => (left >= 40 ? 'ok' : left >= 15 ? 'warn' : 'low');
export const pct = v => `${Math.round(v)}%`;

export const hasBalance = acc =>
    typeof acc?.balance?.remaining === 'number' && Number.isFinite(acc.balance.remaining);

export function fmtBalance(balance, {short = false} = {}) {
    const raw = typeof balance?.remaining === 'number' && Number.isFinite(balance.remaining)
        ? balance.remaining
        : 0;
    const sign = raw < 0 ? '-' : '';
    const abs = Math.abs(raw).toFixed(2);
    const cur = String(balance?.currency ?? 'USD').trim().toUpperCase();
    let amount;
    if (cur === 'USD')
        amount = `${sign}$${abs}`;
    else if (cur === 'EUR')
        amount = `${sign}€${abs}`;
    else if (cur === 'CNY' || cur === 'JPY')
        amount = `${sign}¥${abs}`;
    else if (cur === 'GBP')
        amount = `${sign}£${abs}`;
    else if (cur)
        amount = `${sign}${abs} ${cur}`;
    else
        amount = `${sign}${abs}`;
    return short ? amount : `${amount} left`;
}

export const balanceLevel = acc =>
    (acc?.blocked || !hasBalance(acc) || acc.balance.remaining <= 0) ? 'low' : 'ok';

export const isMain = w => w.name === '5h' || w.name === 'week';
export const needsSignIn = acc => /espial login/.test(acc.error ?? '');
export const plainError = text => text.replace(/: run `espial login [^`]+`/, '');
export const hasHeadroom = acc => acc.headroom !== null && acc.headroom !== undefined && Number.isFinite(acc.headroom);
export const hasQuota = acc => !acc.error && (hasHeadroom(acc) || hasBalance(acc));
export const hasCachedQuota = acc => hasHeadroom(acc) || hasBalance(acc);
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

/** "100/59%" or "$12.50": compact readout for the top bar and switch banners. */
export function panelNumbers(acc) {
    const g = bestPool(acc);
    const v = ['5h', 'week']
        .map(n => windowOf(acc, g, n))
        .filter(Boolean)
        .map(w => Math.round(w.left_pct));
    if (v.length)
        return `${v.join('/')}%`;
    if (hasHeadroom(acc))
        return pct(acc.headroom);
    if (hasBalance(acc))
        return fmtBalance(acc.balance, {short: true});
    return '—';
}

function compareAccounts(a, b) {
    const ah = hasHeadroom(a);
    const bh = hasHeadroom(b);
    if (ah && bh)
        return b.headroom - a.headroom;
    if (ah !== bh)
        return ah ? -1 : 1;
    const ab = hasBalance(a) ? a.balance.remaining : -Infinity;
    const bb = hasBalance(b) ? b.balance.remaining : -Infinity;
    return bb - ab;
}

/** Pick the best visible account for a service, falling back to cached numbers on transient errors. */
export function selectBestAccount(accounts) {
    return (
        accounts.filter(hasQuota).sort(compareAccounts)[0] ??
        accounts.filter(a => hasCachedQuota(a) && !needsSignIn(a)).sort(compareAccounts)[0] ??
        null
    );
}

/** Compact token count: "842", "12.5K", "1.4M", "2.1B". */
export function fmtTokens(n) {
    if (typeof n !== 'number' || !Number.isFinite(n) || n <= 0)
        return '0';
    if (n < 1000)
        return String(Math.round(n));
    if (n < 999_950)
        return `${(n / 1000).toFixed(1)}K`;
    if (n < 999_950_000)
        return `${(n / 1_000_000).toFixed(1)}M`;
    return `${(n / 1_000_000_000).toFixed(1)}B`;
}

/** Compact API-equivalent USD estimate: "~$4.82", "<$0.01", or null. */
export function fmtUsdEstimate(usd) {
    if (typeof usd !== 'number' || !Number.isFinite(usd) || usd <= 0)
        return null;
    if (usd < 0.01)
        return '<$0.01';
    return `~$${usd.toFixed(2)}`;
}

/** Compact popover summary line built from cached `data.usage_today`. */
export function usageTodaySummary(data) {
    const ut = data?.usage_today;
    if (!ut || typeof ut.total_tokens !== 'number' || !Number.isFinite(ut.total_tokens) || ut.total_tokens <= 0)
        return null;
    const label = `Today: ${fmtTokens(ut.total_tokens)} tok`;
    const parts = [];
    const cost = fmtUsdEstimate(ut.estimated_cost_usd);
    if (cost)
        parts.push(`${cost} API est.`);
    if (typeof ut.cache_hit_pct === 'number' && Number.isFinite(ut.cache_hit_pct))
        parts.push(`${Math.round(ut.cache_hit_pct)}% cache`);
    return {label, detail: parts.join(' · ')};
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
