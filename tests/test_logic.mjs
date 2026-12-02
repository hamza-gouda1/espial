// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later

import assert from 'node:assert/strict';
import {
    bestPool,
    evenPace,
    fmtAgo,
    fmtDur,
    forecastStatus,
    level,
    panelNumbers,
    pct,
    selectBestAccount,
} from '../gnome-extension/espial@hamza-gouda/logic.js';

// Formatting & thresholds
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

// Multi-pool & empty-pool selection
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

// Best account selection under 0% blocked, transient error, and expired auth
const zeroBlocked = {id: 'claude-main', headroom: 0, blocked: 'limit reached', error: null};
assert.equal(selectBestAccount([zeroBlocked])?.id, 'claude-main');

const transientErrZero = {id: 'claude-main', headroom: 0, error: 'network: timeout'};
assert.equal(selectBestAccount([transientErrZero])?.id, 'claude-main');

const authErr = {id: 'claude-main', headroom: 0, error: 'login expired: run `espial login claude-main`'};
assert.equal(selectBestAccount([authErr]), null);

const healthyLow = {id: 'codex-a', headroom: 12, error: null};
const healthyHigh = {id: 'codex-b', headroom: 75, error: null};
assert.equal(selectBestAccount([healthyLow, healthyHigh])?.id, 'codex-b');

// Even pace & forecast math
const now = 1_000_000;
assert.equal(evenPace({resets_at: now + 9000, window_mins: 300}, now), 50);
assert.deepEqual(forecastStatus({left_pct: 100}, now), {kind: 'full'});
assert.deepEqual(forecastStatus({left_pct: 0, resets_at: now + 600}, now), {kind: 'empty', resetsAt: now + 600});
assert.equal(forecastStatus({left_pct: 80, resets_at: now + 9000, window_mins: 300}, now).kind, 'lasts');
assert.equal(forecastStatus({left_pct: 20, resets_at: now + 9000, window_mins: 300}, now).kind, 'depleting');

console.log('All Espial extension logic tests passed.');
