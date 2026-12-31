// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later

import assert from 'node:assert/strict';
import {
    SERVICES,
    accountSourceLabel,
    activeUrgency,
    balanceLevel,
    bestPool,
    budgetProgress,
    evenPace,
    fmtAgo,
    fmtAgoCompact,
    fmtBalance,
    fmtDeltaPct,
    fmtDur,
    fmtInt,
    fmtShortDate,
    fmtTokens,
    fmtTokensCompact,
    fmtUsdEstimate,
    forecastStatus,
    formatUsageMarkdown,
    hasBalance,
    hasCachedQuota,
    hasQuota,
    isMain,
    level,
    needsSignIn,
    offlineEstimateInfo,
    panelNumbers,
    parseBudgetInput,
    pct,
    plainError,
    pools,
    pricingCoverageNote,
    resets,
    resolveServices,
    selectBestAccount,
    stackedSegmentWidths,
    switchRecommendations,
    usableResets,
    usageProviderTag,
    usageProviderTitle,
    usageTodayCard,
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
assert.equal(fmtUsdEstimate(1060.87), '~$1,060.87');
assert.equal(fmtUsdEstimate(4119.01), '~$4,119.01');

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
// Expired reset timestamp must yield null secsUntilReset (never "resets in now")
assert.equal(
    activeUrgency(
        {
            ...agActiveDepleting,
            windows: [{name: '5h', left_pct: 0, resets_at: now - 60, window_mins: 300}],
        },
        now
    ).secsUntilReset,
    null
);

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

assert.equal(recsUrgentSmall.length, 1);

// Usage analytics helpers
assert.equal(fmtTokensCompact(0), '0');
assert.equal(fmtTokensCompact(999), '999');
assert.equal(fmtTokensCompact(12_540), '12.5K');
assert.equal(fmtTokensCompact(950_000), '950K');
assert.equal(fmtTokensCompact(4_200_000), '4.2M');
assert.equal(fmtTokensCompact(132_800_000), '133M');
assert.equal(fmtTokensCompact(1_620_000_000), '1.6B');

assert.equal(fmtInt(0), '0');
assert.equal(fmtInt(1842), '1,842');
assert.equal(fmtInt(1234567), '1,234,567');
assert.equal(fmtInt(-4200), '-4,200');

assert.equal(usageProviderTitle('antigravity'), 'Antigravity');
assert.equal(usageProviderTag('antigravity'), 'AG');
assert.equal(usageProviderTitle('claude'), 'Claude');
assert.equal(usageProviderTag('codex'), 'Codex');

assert.equal(fmtShortDate('2026-12-29', '2026-12-29'), 'Today');
assert.equal(fmtShortDate('2026-12-25', '2026-12-29'), 'Dec 25');
assert.equal(fmtShortDate('2026-01-03'), 'Jan 3');

assert.deepEqual(fmtDeltaPct(null), {text: 'No prior baseline', cls: 'esp-subtle'});
assert.deepEqual(fmtDeltaPct({delta_pct: 14.2, label: 'vs prior 7d'}), {text: '+14.2% vs prior 7d', cls: 'esp-warn-text'});
assert.deepEqual(fmtDeltaPct({delta_pct: -6.1, label: 'vs 7d daily avg'}), {text: '-6.1% vs 7d daily avg', cls: 'esp-ok-text'});

const budgetData = {
    config: {daily_token_budget: 200_000_000, daily_cost_budget_usd: 20},
    usage_today: {total_tokens: 180_000_000, week_total_tokens: 1_620_000_000, estimated_cost_usd: 24.5, cache_hit_pct: 91.4},
};
const bItems = budgetProgress(budgetData);
assert.equal(bItems.length, 2);
assert.equal(bItems[0].kind, 'token');
assert.equal(bItems[0].level, 'warn');
assert.equal(bItems[0].crossed, false);
assert.equal(bItems[1].kind, 'cost');
assert.equal(bItems[1].level, 'low');
assert.equal(bItems[1].crossed, true);

const cardBoth = usageTodayCard(budgetData);
assert.equal(cardBoth.left, 'Today: 180.0M tok · 91% cache');
assert.equal(cardBoth.right, '~$24.50 · 7d: 1.6B');
assert.equal(cardBoth.budgetBar.level, 'low');

const cardUnpriced = usageTodayCard({
    usage_today: {total_tokens: 132_800_000, week_total_tokens: 1_620_000_000, estimated_cost_usd: null, cache_hit_pct: 91.4},
});
assert.equal(cardUnpriced.left, 'Today: 132.8M tok · 91% cache');
assert.equal(cardUnpriced.right, '7d: 1.6B · Analytics');
assert.equal(cardUnpriced.budgetBar, null);
assert.equal(usageTodayCard({usage_today: {total_tokens: 0, week_total_tokens: 0}}), null);

// Stacked segment widths always sum exactly to target width
const segs = stackedSegmentWidths(
    [
        {id: 'a', value: 900},
        {id: 'b', value: 1},
        {id: 'c', value: 0},
        {id: 'd', value: 99},
    ],
    396,
    5
);
assert.equal(segs.find(s => s.id === 'c').width, 0);
assert.ok(segs.find(s => s.id === 'b').width >= 5);
assert.equal(segs.reduce((s, x) => s + x.width, 0), 396);
assert.deepEqual(
    stackedSegmentWidths([{id: 'a', value: 0}], 200),
    [{id: 'a', value: undefined, width: 0}].map(({id, width}) => ({id, width}))
);

assert.equal(
    pricingCoverageNote({
        totals: {estimated_cost_usd: 14.8, unpriced_tokens: 0},
        providers: [{key: 'claude', estimated_cost_usd: 14.8, unpriced_tokens: 0}],
    }),
    'Public API list est.'
);
assert.equal(
    pricingCoverageNote({
        totals: {estimated_cost_usd: null, unpriced_tokens: 5000},
        providers: [{key: 'antigravity', estimated_cost_usd: null, unpriced_tokens: 5000}],
    }),
    'Unpriced models only'
);
assert.equal(
    pricingCoverageNote({
        totals: {estimated_cost_usd: 14.8, unpriced_tokens: 90000},
        providers: [
            {key: 'claude', estimated_cost_usd: 14.8, unpriced_tokens: 0},
            {key: 'antigravity', estimated_cost_usd: null, unpriced_tokens: 90000},
        ],
    }),
    'Claude priced · AG unpriced'
);

const mdOut = formatUsageMarkdown({
    since: '2026-12-23',
    until: '2026-12-29',
    provider_filter: null,
    comparison: {delta_pct: 12.5, label: 'vs prior 7d'},
    cache_savings: {estimated_saved_usd: 8.4},
    totals: {
        total_tokens: 1_000_000,
        requests: 42,
        cache_read_tokens: 800_000,
        cache_write_tokens: 100_000,
        cache_hit_pct: 80.0,
        estimated_cost_usd: 2.15,
        unpriced_tokens: 0,
    },
    providers: [{key: 'claude', share_pct: 100.0, total_tokens: 1_000_000, cache_hit_pct: 80.0, estimated_cost_usd: 2.15, unpriced_tokens: 0}],
    models: [{key: 'claude-sonnet-5-6', share_pct: 100.0, total_tokens: 1_000_000, cache_hit_pct: 80.0, estimated_cost_usd: 2.15}],
    cost_disclaimer: 'API-equivalent estimate based on public list prices (not billed cost).',
});
assert.ok(mdOut.includes('## Espial Usage (2026-12-23 to 2026-12-29)'));
assert.ok(mdOut.includes('+12.5% vs prior 7d'));
assert.ok(mdOut.includes('claude-sonnet-5-6'));
assert.ok(mdOut.includes('API-equivalent estimate'));

assert.deepEqual(parseBudgetInput('token', ''), {ok: true, value: 'off'});
assert.deepEqual(parseBudgetInput('token', '200M'), {ok: true, value: '200M'});
assert.deepEqual(parseBudgetInput('token', '1.5B'), {ok: true, value: '1.5B'});
assert.equal(parseBudgetInput('token', '-10').ok, false);
assert.equal(parseBudgetInput('token', '5T').ok, false);
assert.deepEqual(parseBudgetInput('cost', '$15.50'), {ok: true, value: '15.50'});
assert.deepEqual(parseBudgetInput('cost', 'off'), {ok: true, value: 'off'});
assert.equal(parseBudgetInput('cost', '0.001').ok, false);
assert.equal(parseBudgetInput('cost', 'abc').ok, false);

// WCAG 1.4.11 non-text contrast guard: light-mode bar fill vs. adjacent unfilled track.
{
    const fs = await import('node:fs');
    const css = fs.readFileSync(new URL('../gnome-extension/espial@hamza-gouda/stylesheet.css', import.meta.url), 'utf8');
    const trackMatch = css.match(/\.esp-light \.esp-bar-track[\s\S]*?background-color:\s*rgba\((\d+),\s*(\d+),\s*(\d+),\s*([\d.]+)\)/);
    const fillMatch = css.match(/\.esp-light \.esp-bar-fill\s*\{\s*background-color:\s*rgba\((\d+),\s*(\d+),\s*(\d+),\s*([\d.]+)\)/);
    assert.ok(trackMatch && fillMatch, 'expected light bar track and fill rules');
    const blend = (fg, bg, a) => fg.map((v, i) => a * v + (1 - a) * bg[i]);
    const lin = (v) => {
        const c = v / 255;
        return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
    };
    const lum = ([r, g, b]) => 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
    const contrast = (c1, c2) => {
        const [hi, lo] = [lum(c1), lum(c2)].sort((a, b) => b - a);
        return (hi + 0.05) / (lo + 0.05);
    };
    const card = [0xef, 0xe9, 0xdf];
    const track = blend([+trackMatch[1], +trackMatch[2], +trackMatch[3]], card, +trackMatch[4]);
    const fill = blend([+fillMatch[1], +fillMatch[2], +fillMatch[3]], track, +fillMatch[4]);
    const ratio = contrast(fill, track);
    assert.ok(ratio >= 3.0, `light bar fill vs track contrast ${ratio.toFixed(2)}:1 < 3.0:1`);
}

// GTK4 & St focus hygiene guard: no bare *:focus-visible or row:focus-visible.
{
    const fs = await import('node:fs');
    const css = fs.readFileSync(new URL('../gnome-extension/espial@hamza-gouda/stylesheet.css', import.meta.url), 'utf8');
    const prefs = fs.readFileSync(new URL('../gnome-extension/espial@hamza-gouda/prefs.js', import.meta.url), 'utf8');

    assert.doesNotMatch(css, /\*:focus-visible/, 'stylesheet.css must not use bare *:focus-visible');
    assert.doesNotMatch(css, /(?:^|[\s,])row:focus-visible/, 'stylesheet.css must not use bare row:focus-visible');
    assert.doesNotMatch(prefs, /\*:focus-visible/, 'prefs.js must not use bare *:focus-visible');
    assert.doesNotMatch(prefs, /set_focus_visible\s*\(\s*false\s*\)/, 'prefs.js must never call set_focus_visible(false)');

    const focusBlock = prefs.match(/const PREFS_FOCUS_CSS = `([\s\S]*?)`;/);
    assert.ok(focusBlock, 'prefs.js must define PREFS_FOCUS_CSS');
    for (const rule of focusBlock[1].matchAll(/([^{}]+)\{([^{}]+)\}/g)) {
        const decl = rule[2];
        const selectors = rule[1].split(',').map(s => s.trim()).filter(Boolean);
        for (const sel of selectors) {
            if (!sel.includes(':focus-visible'))
                continue;
            const isContainerReset = /\b(?:scrolledwindow|list):focus-visible$/.test(sel) && /outline:\s*none/.test(decl);
            const isPairedLeaf = sel.includes(':focus:focus-visible') || sel.includes(':focus-within:focus-visible');
            assert.ok(isContainerReset || isPairedLeaf, `unsafe :focus-visible selector in prefs.js: ${sel}`);
        }
    }
    assert.match(prefs, /outline-offset:\s*-2px;/, 'prefs.js focus ring must use inset outline-offset: -2px');
    assert.match(prefs, /Gtk\.StyleContext\.add_provider_for_display/, 'prefs.js must register its CSS provider');
    assert.match(prefs, /Gtk\.StyleContext\.remove_provider_for_display/, 'prefs.js must remove its CSS provider on close');
    assert.match(prefs, /instanceof Gtk\.ScrolledWindow\s*\|\|\s*root instanceof Gtk\.ListBox/, 'prefs.js must check ScrolledWindow and ListBox');
    assert.match(prefs, /set_focusable\s*\(\s*false\s*\)/, 'prefs.js must call set_focusable(false) on structural containers');
}

// Usage CVD-safe palette, text contrast, and tabular numerals guard.
{
    const fs = await import('node:fs');
    const css = fs.readFileSync(new URL('../gnome-extension/espial@hamza-gouda/stylesheet.css', import.meta.url), 'utf8');
    const hexRgb = h => {
        const s = h.replace('#', '');
        return [parseInt(s.slice(0, 2), 16), parseInt(s.slice(2, 4), 16), parseInt(s.slice(4, 6), 16)];
    };
    const blend = (fg, bg, a) => fg.map((v, i) => a * v + (1 - a) * bg[i]);
    const srgbLin = v => {
        const c = v / 255;
        return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
    };
    const linSrgb = c => {
        const x = Math.max(0, Math.min(1, c));
        return (x <= 0.0031308 ? 12.92 * x : 1.055 * (x ** (1 / 2.4)) - 0.055) * 255;
    };
    const lum = ([r, g, b]) => 0.2126 * srgbLin(r) + 0.7152 * srgbLin(g) + 0.0722 * srgbLin(b);
    const contrast = (c1, c2) => {
        const [hi, lo] = [lum(c1), lum(c2)].sort((a, b) => b - a);
        return (hi + 0.05) / (lo + 0.05);
    };
    const MACHADO = {
        deutan: [[0.367322, 0.860646, -0.227968], [0.280085, 0.672501, 0.047413], [-0.011820, 0.042940, 0.968881]],
        protan: [[0.152286, 1.052583, -0.204868], [0.114503, 0.786281, 0.099216], [-0.003882, -0.048116, 1.051998]],
        tritan: [[1.255528, -0.076749, -0.178779], [-0.078411, 0.930809, 0.147602], [0.004733, 0.691367, 0.303900]],
    };
    const simCvd = (rgb, kind) => {
        const lin = rgb.map(srgbLin);
        const m = MACHADO[kind];
        return m.map(row => linSrgb(row[0] * lin[0] + row[1] * lin[1] + row[2] * lin[2]));
    };
    const toOklab = rgb => {
        const [r, g, b] = rgb.map(srgbLin);
        const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
        const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
        const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
        return [
            0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
            0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
        ];
    };
    const oklabDelta = (c1, c2) => {
        const a = toOklab(c1);
        const b = toOklab(c2);
        return Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]) * 100;
    };
    const getHex = (mode, cls) => {
        const re = new RegExp(`\\.esp-${mode} \\.${cls}\\s*\\{\\s*(?:background-)?color:\\s*(#[0-9A-Fa-f]{6});\\s*\\}`);
        const m = css.match(re);
        assert.ok(m, `missing .esp-${mode} .${cls} hex color rule`);
        return hexRgb(m[1]);
    };
    const getRgba = (mode, cls) => {
        const re = new RegExp(`\\.esp-${mode} \\.${cls}[^{]*\\{[^}]*background-color:\\s*rgba\\((\\d+),\\s*(\\d+),\\s*(\\d+),\\s*([\\d.]+)\\)`);
        const m = css.match(re);
        assert.ok(m, `missing .esp-${mode} .${cls} rgba background rule`);
        return {rgb: [+m[1], +m[2], +m[3]], alpha: +m[4]};
    };

    const segNames = ['esp-seg-cache-read', 'esp-seg-input', 'esp-seg-cache-write', 'esp-seg-output'];
    const configs = [
        {mode: 'dark', card: hexRgb('#1C1615'), surf2: hexRgb('#151110'), minSubtleCard: 5.8, minSubtleSurf2: 5.8},
        {mode: 'light', card: hexRgb('#EFE9DF'), surf2: hexRgb('#E6DDD0'), minSubtleCard: 5.6, minSubtleSurf2: 4.5},
    ];
    for (const cfg of configs) {
        const trackSpec = getRgba(cfg.mode, 'esp-stack-track');
        const track = blend(trackSpec.rgb, cfg.card, trackSpec.alpha);
        const segColors = segNames.map(name => ({name, rgb: getHex(cfg.mode, name)}));
        for (const s of segColors) {
            const crCard = contrast(s.rgb, cfg.card);
            const crTrack = contrast(s.rgb, track);
            assert.ok(crCard >= 3.0, `${cfg.mode} ${s.name} vs card ${crCard.toFixed(2)}:1 < 3.0:1`);
            assert.ok(crTrack >= 3.0, `${cfg.mode} ${s.name} vs track ${crTrack.toFixed(2)}:1 < 3.0:1`);
        }
        for (const kind of ['deutan', 'protan', 'tritan']) {
            for (let i = 0; i < segColors.length; i++) {
                for (let j = i + 1; j < segColors.length; j++) {
                    const dE = oklabDelta(simCvd(segColors[i].rgb, kind), simCvd(segColors[j].rgb, kind));
                    assert.ok(
                        dE >= 6.0,
                        `${cfg.mode} ${kind} ${segColors[i].name} vs ${segColors[j].name} dE=${dE.toFixed(1)} < 6.0`
                    );
                }
            }
        }
        const subtle = getHex(cfg.mode, 'esp-subtle');
        assert.ok(contrast(subtle, cfg.card) >= cfg.minSubtleCard, `${cfg.mode} subtle vs card contrast too low`);
        assert.ok(contrast(subtle, cfg.surf2) >= cfg.minSubtleSurf2, `${cfg.mode} subtle vs secondary surface contrast too low`);
        const tealText = getHex(cfg.mode, 'esp-teal-text');
        const wellSpec = getRgba(cfg.mode, 'esp-savings-well');
        const well = blend(wellSpec.rgb, cfg.card, wellSpec.alpha);
        const wellCr = contrast(tealText, well);
        assert.ok(wellCr >= 4.5, `${cfg.mode} esp-teal-text vs savings well ${wellCr.toFixed(2)}:1 < 4.5:1`);
    }

    for (const cls of ['esp-kpi-value', 'esp-tnum', 'esp-num', 'esp-panel-pct', 'esp-seg-btn', 'esp-small-btn', 'esp-usage-card']) {
        const re = new RegExp(`\\.${cls}\\s*\\{[^}]*font-feature-settings:\\s*"tnum"`);
        assert.match(css, re, `${cls} must declare font-feature-settings: "tnum"`);
    }
}

console.log('All Espial extension logic tests passed.');
