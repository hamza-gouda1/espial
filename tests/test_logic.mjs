// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later

import assert from 'node:assert/strict';
import {
    SERVICES,
    accountSourceLabel,
    activeUrgency,
    balanceLevel,
    bestPool,
    evenPace,
    fmtAgo,
    fmtAgoCompact,
    fmtBalance,
    fmtDur,
    fmtTokens,
    fmtUsdEstimate,
    forecastStatus,
    hasBalance,
    hasCachedQuota,
    hasQuota,
    isMain,
    level,
    needsSignIn,
    offlineEstimateInfo,
    panelNumbers,
    pct,
    plainError,
    pools,
    resets,
    resolveServices,
    selectBestAccount,
    switchRecommendations,
    usableResets,
    usageTodaySummary,
    windowOf,
} from '../gnome-extension/espial@hamza-gouda/logic.js';

// Formatting & thresholds
assert.equal(SERVICES.length, 8);
assert.deepEqual(
    SERVICES.map(s => s.id),
    ['codex', 'antigravity', 'claude', 'zai', 'openrouter', 'deepseek', 'kimi', 'custom']
);
assert.equal(fmtDur(-10), 'now');
assert.equal(fmtDur(0), 'now');
assert.equal(fmtDur(45), '<1m');
assert.equal(fmtDur(15 * 60), '15m');
assert.equal(fmtDur(2 * 3600 + 5 * 60), '2h 05m');
assert.equal(fmtDur(26 * 3600), '1d 2h');
assert.equal(fmtAgo(25), 'just now');
assert.equal(fmtAgo(180), '3m ago');
assert.equal(level(40), 'ok');
assert.equal(level(39.9), 'warn');
assert.equal(level(15), 'warn');
assert.equal(level(14.9), 'low');
assert.equal(pct(68.6), '69%');

// Dynamic provider resolution
assert.deepEqual(
    resolveServices({}).map(s => s.id),
    SERVICES.map(s => s.id)
);
assert.deepEqual(
    resolveServices({providers: []}).map(s => s.id),
    SERVICES.map(s => s.id)
);
assert.deepEqual(
    resolveServices({
        providers: [
            {id: 'acme', title: 'Acme AI', tag: 'ACME', auth: 'keyring'},
            {id: 'acme', title: 'Duplicate Acme', tag: 'DUP', auth: 'cli'},
            {id: 'beta-cloud'},
        ],
    }),
    [
        {id: 'acme', title: 'Acme AI', tag: 'ACME', auth: 'keyring'},
        {id: 'beta-cloud', title: 'Beta Cloud', tag: 'Beta C', auth: 'custom'},
    ]
);
const withFuture = resolveServices({
    accounts: [{provider: 'future-provider'}, {provider: 'future-provider'}, {provider: 'deepseek'}],
});
assert.equal(withFuture.length, SERVICES.length + 1);
assert.deepEqual(withFuture.at(-1), {
    id: 'future-provider',
    title: 'Future Provider',
    tag: 'Future',
    auth: 'custom',
});

// Account source labels
assert.equal(accountSourceLabel({provider: 'antigravity'}), 'Antigravity app');
assert.equal(accountSourceLabel({provider: 'zai'}), 'API key');
assert.equal(accountSourceLabel({provider: 'openrouter'}), 'API key');
assert.equal(accountSourceLabel({provider: 'deepseek'}), 'API key');
assert.equal(accountSourceLabel({provider: 'kimi'}), 'API key');
assert.equal(accountSourceLabel({provider: 'custom'}), 'API key');
assert.equal(accountSourceLabel({provider: 'codex', shared: true}), 'App login');
assert.equal(accountSourceLabel({provider: 'claude', shared: false}), 'Own login');
assert.equal(
    accountSourceLabel({provider: 'local-app'}, [{id: 'local-app', title: 'Local', tag: 'Loc', auth: 'app'}]),
    'Local app'
);

// Balance formatting & predicates
assert.equal(fmtBalance({remaining: 12.5, currency: 'USD'}), '$12.50 left');
assert.equal(fmtBalance({remaining: 12.5, currency: 'USD'}, {short: true}), '$12.50');
assert.equal(fmtBalance({remaining: 8.2, currency: 'eur'}), '€8.20 left');
assert.equal(fmtBalance({remaining: 10, currency: 'CNY'}), '¥10.00 left');
assert.equal(fmtBalance({remaining: -3.25, currency: 'USD'}), '-$3.25 left');
assert.equal(fmtBalance({remaining: -3.25, currency: 'USD'}, {short: true}), '-$3.25');
assert.equal(fmtBalance({remaining: 4.5, currency: 'CAD'}), '4.50 CAD left');
assert.equal(fmtBalance({remaining: 4.5, currency: 'CAD'}, {short: true}), '4.50 CAD');
assert.equal(fmtBalance({remaining: Number.NaN, currency: 'EUR'}), '€0.00 left');
assert.equal(fmtBalance({remaining: Number.POSITIVE_INFINITY, currency: 'USD'}), '$0.00 left');
assert.equal(fmtBalance(null), '$0.00 left');

assert.equal(hasBalance({balance: {remaining: 12.5, currency: 'USD'}}), true);
assert.equal(hasBalance({balance: {remaining: 0, currency: 'USD'}}), true);
assert.equal(hasBalance({balance: {remaining: Number.NaN, currency: 'USD'}}), false);
assert.equal(hasBalance({balance: null}), false);

assert.equal(balanceLevel({balance: {remaining: 5, currency: 'USD'}, blocked: null}), 'ok');
assert.equal(balanceLevel({balance: {remaining: 0, currency: 'USD'}, blocked: null}), 'low');
assert.equal(balanceLevel({balance: {remaining: -1, currency: 'USD'}, blocked: null}), 'low');
assert.equal(balanceLevel({balance: {remaining: 5, currency: 'USD'}, blocked: 'insufficient balance'}), 'low');
assert.equal(balanceLevel({balance: null, blocked: null}), 'low');

// Window & helper predicates
assert.equal(isMain({name: '5h'}), true);
assert.equal(isMain({name: 'week'}), true);
assert.equal(isMain({name: 'tools/mo'}), false);
assert.equal(needsSignIn({error: 'login expired: run `espial login claude-main`'}), true);
assert.equal(needsSignIn({error: 'network timeout'}), false);
assert.equal(
    plainError('login expired: run `espial login claude-main`'),
    'login expired'
);
assert.equal(hasQuota({headroom: 50, error: null}), true);
assert.equal(hasQuota({headroom: 50, error: 'offline'}), false);
assert.equal(hasQuota({headroom: null, balance: {remaining: 5, currency: 'USD'}, error: null}), true);
assert.equal(hasQuota({headroom: null, balance: {remaining: 5, currency: 'USD'}, error: 'timeout'}), false);
assert.equal(hasQuota({headroom: null, balance: null, error: null}), false);
assert.equal(hasCachedQuota({headroom: 0, error: 'timeout'}), true);
assert.equal(hasCachedQuota({headroom: null, balance: {remaining: 0, currency: 'USD'}, error: 'timeout'}), true);
assert.equal(hasCachedQuota({headroom: null}), false);

const perkAcc = {
    perks: [
        {kind: 'reset', label: 'Free reset', usable: true},
        {kind: 'reset', label: 'Banked reset', usable: false},
        {kind: 'credits', label: 'Credits'},
    ],
};
assert.equal(resets(perkAcc).length, 2);
assert.equal(usableResets(perkAcc).length, 1);

// Multi-pool & empty-pool selection
assert.deepEqual(
    pools({windows: [{group: 'Gemini'}, {group: null}, {group: 'Claude/GPT'}, {group: 'Gemini'}]}),
    [null, 'Gemini', 'Claude/GPT']
);
assert.equal(bestPool({windows: []}), null);
assert.equal(
    bestPool({
        windows: [
            {group: 'Gemini', name: '5h', left_pct: 20},
            {group: 'Gemini', name: 'week', left_pct: 50},
            {group: 'Claude/GPT', name: '5h', left_pct: 80},
            {group: 'Claude/GPT', name: 'week', left_pct: 60},
        ],
    }),
    'Claude/GPT'
);
assert.equal(windowOf({windows: [{group: null, name: '5h', left_pct: 77}]}, null, '5h')?.left_pct, 77);

// Panel numbers
assert.equal(
    panelNumbers({
        headroom: 0,
        windows: [
            {group: null, name: '5h', left_pct: 100},
            {group: null, name: 'week', left_pct: 0},
        ],
    }),
    '100/0%'
);
assert.equal(
    panelNumbers({
        headroom: 72.4,
        windows: [{group: null, name: 'month', left_pct: 72.4}],
    }),
    '72%'
);
assert.equal(
    panelNumbers({
        headroom: null,
        balance: {remaining: 12.5, currency: 'USD'},
        windows: [],
    }),
    '$12.50'
);
assert.equal(panelNumbers({headroom: null, windows: []}), '—');

// Best account selection under 0% blocked, transient error, expired auth, and balances
const zeroBlocked = {id: 'claude-main', headroom: 0, blocked: 'limit reached', error: null};
assert.equal(selectBestAccount([zeroBlocked])?.id, 'claude-main');

const transientErrZero = {id: 'claude-main', headroom: 0, error: 'network: timeout'};
assert.equal(selectBestAccount([transientErrZero])?.id, 'claude-main');

const authErr = {id: 'claude-main', headroom: 0, error: 'login expired: run `espial login claude-main`'};
assert.equal(selectBestAccount([authErr]), null);

const healthyLow = {id: 'codex-a', headroom: 12, error: null};
const healthyHigh = {id: 'codex-b', headroom: 75, error: null};
assert.equal(selectBestAccount([healthyLow, healthyHigh])?.id, 'codex-b');

const balLow = {id: 'deepseek-low', headroom: null, balance: {remaining: 4.5, currency: 'USD'}, error: null};
const balHigh = {id: 'deepseek-high', headroom: null, balance: {remaining: 25, currency: 'USD'}, error: null};
const balAuthExpired = {
    id: 'deepseek-expired',
    headroom: null,
    balance: {remaining: 100, currency: 'USD'},
    error: 'API key rejected: run `espial login deepseek-expired`',
};
const balTransientErr = {
    id: 'deepseek-err',
    headroom: null,
    balance: {remaining: 50, currency: 'USD'},
    error: 'network: timeout',
};
assert.equal(selectBestAccount([balLow, balHigh, balAuthExpired])?.id, 'deepseek-high');
assert.equal(selectBestAccount([balLow, balTransientErr, balAuthExpired])?.id, 'deepseek-low');
assert.equal(selectBestAccount([balTransientErr, balAuthExpired])?.id, 'deepseek-err');
assert.equal(selectBestAccount([balAuthExpired]), null);

// Even pace & forecast math
const now = 1_000_000;
assert.equal(evenPace({resets_at: now + 9000, window_mins: 300}, now), 50);
assert.equal(evenPace({resets_at: null, window_mins: 300}, now), null);
assert.deepEqual(forecastStatus({left_pct: 100}, now), {kind: 'full'});
assert.deepEqual(forecastStatus({left_pct: 0, resets_at: now + 600}, now), {kind: 'empty', resetsAt: now + 600});
assert.equal(forecastStatus({left_pct: 80, resets_at: now + 9000, window_mins: 300}, now).kind, 'lasts');
assert.equal(forecastStatus({left_pct: 20, resets_at: now + 9000, window_mins: 300}, now).kind, 'depleting');
assert.equal(forecastStatus({left_pct: 50, resets_at: now - 10, window_mins: 300}, now).kind, 'unknown');

// Token usage formatting & popover summary
assert.equal(fmtTokens(0), '0');
assert.equal(fmtTokens(-5), '0');
assert.equal(fmtTokens(Number.NaN), '0');
assert.equal(fmtTokens(Number.POSITIVE_INFINITY), '0');
assert.equal(fmtTokens(842), '842');
assert.equal(fmtTokens(1_000), '1.0K');
assert.equal(fmtTokens(12_540), '12.5K');
assert.equal(fmtTokens(999_949), '999.9K');
assert.equal(fmtTokens(999_950), '1.0M');
assert.equal(fmtTokens(4_200_000), '4.2M');
assert.equal(fmtTokens(999_950_000), '1.0B');
assert.equal(fmtTokens(2_150_000_000), '2.1B');

assert.equal(fmtUsdEstimate(null), null);
assert.equal(fmtUsdEstimate(0), null);
assert.equal(fmtUsdEstimate(-1), null);
assert.equal(fmtUsdEstimate(Number.NaN), null);
assert.equal(fmtUsdEstimate(0.004), '<$0.01');
assert.equal(fmtUsdEstimate(4.823), '~$4.82');

assert.equal(usageTodaySummary(null), null);
assert.equal(usageTodaySummary({}), null);
assert.equal(usageTodaySummary({usage_today: {total_tokens: 0}}), null);
assert.equal(usageTodaySummary({usage_today: {total_tokens: -10}}), null);
assert.deepEqual(
    usageTodaySummary({
        usage_today: {
            total_tokens: 4_200_000,
            estimated_cost_usd: 4.82,
            cache_hit_pct: 94.2,
        },
    }),
    {label: 'Today: 4.2M tok', detail: '~$4.82 API est. · 94% cache'}
);
assert.deepEqual(
    usageTodaySummary({
        usage_today: {
            total_tokens: 150_000,
            estimated_cost_usd: null,
            cache_hit_pct: 60,
        },
    }),
    {label: 'Today: 150.0K tok', detail: '60% cache'}
);
assert.deepEqual(
    usageTodaySummary({
        usage_today: {
            total_tokens: 900,
            estimated_cost_usd: 0.002,
            cache_hit_pct: null,
        },
    }),
    {label: 'Today: 900 tok', detail: '<$0.01 API est.'}
);

// Offline estimates, compact ages, urgency, and switch recommendations
assert.equal(fmtAgoCompact(10), 'just now');
assert.equal(fmtAgoCompact(12 * 60 + 5), '12m ago');
assert.equal(fmtAgoCompact(3 * 3600 + 20), '3h ago');
assert.equal(fmtAgoCompact(4 * 86_400 + 15 * 3600), '4d ago');

assert.equal(offlineEstimateInfo({offline: null}, now, 'Antigravity'), null);
const agRefilled = {
    id: 'ag-2',
    provider: 'antigravity',
    label: 'AG Personal',
    offline: 'not the account open in Antigravity',
    updated_at: now - (4 * 86_400 + 15 * 3600),
    headroom: 100,
    error: null,
    windows: [
        {name: '5h', left_pct: 100, detail: 'estimated refilled since last check'},
        {name: 'week', left_pct: 100, detail: 'estimated refilled since last check'},
    ],
};
const infoRefilled = offlineEstimateInfo(agRefilled, now, 'Antigravity');
assert.equal(infoRefilled.allRefilled, true);
assert.equal(infoRefilled.partialRefilled, false);
assert.equal(infoRefilled.badge, 'Cached 4d ago');
assert.equal(infoRefilled.switchSummary, 'est. refilled');
assert.equal(
    infoRefilled.drawerExplanation,
    'Not open in Antigravity — estimated from last check 4d 15h ago + reset timers.'
);

const agPartial = {
    id: 'ag-3',
    provider: 'antigravity',
    label: 'AG Side',
    offline: 'not the account open in Antigravity',
    updated_at: now - 3 * 3600,
    headroom: 72,
    error: null,
    windows: [
        {name: '5h', left_pct: 100, detail: 'estimated refilled since last check'},
        {name: 'week', left_pct: 72},
    ],
};
const infoPartial = offlineEstimateInfo(agPartial, now, 'Antigravity');
assert.equal(infoPartial.allRefilled, false);
assert.equal(infoPartial.partialRefilled, true);
assert.equal(infoPartial.switchSummary, '5h est. refilled');
assert.equal(infoPartial.badge, 'Cached 3h ago');

const agClosed = {
    offline: 'Antigravity app is closed',
    updated_at: now - 1800,
    headroom: 60,
    windows: [{name: '5h', left_pct: 60}],
};
assert.equal(
    offlineEstimateInfo(agClosed, now, 'Antigravity').drawerExplanation,
    'Antigravity app is closed — estimated from last check 30m ago + reset timers.'
);

const agActiveDepleting = {
    id: 'ag-1',
    provider: 'antigravity',
    label: 'AG Work',
    in_app: true,
    offline: null,
    error: null,
    headroom: 28,
    windows: [
        {name: '5h', left_pct: 28, resets_at: now + 9000, window_mins: 300},
        {name: 'week', left_pct: 80, resets_at: now + 300000, window_mins: 10080},
    ],
};
const urg = activeUrgency(agActiveDepleting, now);
assert.equal(urg.kind, 'depleting');
assert.equal(urg.shortWindow, '5h');
assert.equal(activeUrgency({...agActiveDepleting, offline: 'closed'}, now), null);

const recs = switchRecommendations(
    [agActiveDepleting, agRefilled],
    [{id: 'antigravity', title: 'Antigravity', tag: 'AG', auth: 'app'}],
    now
);
assert.equal(recs.length, 1);
assert.equal(recs[0].best.id, 'ag-2');
assert.equal(recs[0].offlineInfo.allRefilled, true);
assert.equal(recs[0].urgency.kind, 'depleting');

// Urgency triggers recommendation even when delta < 10%
const recsUrgentSmall = switchRecommendations(
    [
        {
            id: 'ag-cur',
            provider: 'antigravity',
            label: 'AG Cur',
            in_app: true,
            headroom: 20,
            windows: [{name: '5h', left_pct: 20, resets_at: now + 9000, window_mins: 300}],
        },
        {
            id: 'ag-alt',
            provider: 'antigravity',
            label: 'AG Alt',
            headroom: 26,
            windows: [{name: '5h', left_pct: 26, resets_at: now + 9000, window_mins: 300}],
        },
    ],
    [{id: 'antigravity', title: 'Antigravity', tag: 'AG', auth: 'app'}],
    now
);
assert.equal(recsUrgentSmall.length, 1);

console.log('All Espial extension logic tests passed.');
