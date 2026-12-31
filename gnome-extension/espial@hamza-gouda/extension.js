// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Espial: live quota for every AI subscription account in the top bar.
//
// The espial daemon keeps numbers fresh in the background; this extension
// reads cached state instantly with `espial --json --cached --all` and watches
// the config/state folders for instant updates.

import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Gio from 'gi://Gio';
import St from 'gi://St';
import Clutter from 'gi://Clutter';
import Pango from 'gi://Pango';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

import {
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
    hasHeadroom,
    hasQuota,
    isMain,
    level,
    needsSignIn,
    offlineEstimateInfo,
    panelNumbers,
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
    usageProviderTitle,
    usageTodayCard,
    windowOf,
} from './logic.js';

const UI_TICK_SECS = 60;
const SUBPROC_TIMEOUT_SECS = 35;
const INSTALL_DOCS_URL = 'https://github.com/hamza-gouda1/espial#installation';

const CENTER = Clutter.ActorAlign.CENTER;
const END = Clutter.ActorAlign.END;
const START = Clutter.ActorAlign.START;
const METER_W = 198;
const TEXT_W = 444;
const USAGE_INNER_W = 444;
const FACT_LABEL_W = 84;

const VBOX_PROPS = GObject.Object.find_property.call(St.BoxLayout, 'orientation')
    ? {orientation: Clutter.Orientation.VERTICAL}
    : {vertical: true};
const vbox = (props = {}) => new St.BoxLayout({...VBOX_PROPS, ...props});

// ------------------------------------------------------------ formatting & widgets

const nowSecs = () => Math.floor(Date.now() / 1000);
const fmtClock = ts => GLib.DateTime.new_from_unix_local(ts).format('%a %H:%M');

/** "today 15:27", "tomorrow 04:02" or "by Thu 04:02" ("Thu 04:02" without `by`). */
function fmtWhen(ts, now, by = true) {
    const at = GLib.DateTime.new_from_unix_local(ts);
    const today = GLib.DateTime.new_from_unix_local(now);
    const atDay = GLib.DateTime.new_local(at.get_year(), at.get_month(), at.get_day_of_month(), 0, 0, 0);
    const todayDay = GLib.DateTime.new_local(today.get_year(), today.get_month(), today.get_day_of_month(), 0, 0, 0);
    const days = Math.round((atDay.to_unix() - todayDay.to_unix()) / 86400);
    if (days === 0)
        return `today ${at.format('%H:%M')}`;
    if (days === 1)
        return `tomorrow ${at.format('%H:%M')}`;
    if (days < 0)
        return at.format('%a %H:%M');
    return `${by ? 'by ' : ''}${at.format('%a %H:%M')}`;
}

function forecast(w, now) {
    const st = forecastStatus(w, now);
    switch (st.kind) {
    case 'full':
        return {text: 'Nothing used yet', cls: 'esp-muted'};
    case 'empty':
        return {text: st.resetsAt ? `Empty until ${fmtClock(st.resetsAt)}` : 'Empty', cls: 'esp-low-text'};
    case 'lasts':
        return {text: 'Lasts until reset', cls: 'esp-muted'};
    case 'depleting':
        return {text: `At this pace, empty ${fmtWhen(st.emptyAt, now)}`, cls: 'esp-warn-text'};
    default:
        return null;
    }
}

function label(text, styleClass = '', props = {}) {
    return new St.Label({text, style_class: styleClass, y_align: CENTER, ...props});
}

function panelLabel(text, styleClass) {
    const l = label(text, styleClass);
    l.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
    return l;
}

function wrap(text, styleClass, width = TEXT_W, props = {}) {
    const l = label(text, styleClass, {style: `width: ${width}px;`, ...props});
    l.clutter_text.line_wrap = true;
    l.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
    return l;
}

function warnIcon(size = 13, styleClass = 'esp-low-text') {
    return new St.Icon({
        icon_name: 'dialog-warning-symbolic',
        icon_size: size,
        style_class: styleClass,
        y_align: CENTER,
    });
}

function progressBar(width, height, left, pace, showTick = true) {
    const track = new St.Widget({
        style_class: 'esp-track',
        style: `width: ${width}px; height: ${height}px;`,
        y_align: CENTER,
    });
    const clamped = Math.max(0, Math.min(100, left));
    const fillW = Math.round((width * clamped) / 100);
    if (fillW > 0) {
        track.add_child(new St.Widget({
            style_class: `esp-fill esp-bg-${level(clamped)}`,
            style: `width: ${Math.max(height, fillW)}px; height: ${height}px;`,
        }));
    }
    if (showTick && pace !== null && pace !== undefined && pace > 1.5 && pace < 98.5) {
        const scale = St.ThemeContext.get_for_stage(global.stage).scale_factor;
        const tick = new St.Widget({
            style_class: 'esp-tick',
            style: `width: 2px; height: ${height + 4}px;`,
        });
        tick.set_position(Math.round(((width * pace) / 100 - 1) * scale), -2 * scale);
        track.add_child(tick);
    }
    return track;
}

const fmtIn = secs => (secs <= 0 ? 'now' : `in ${fmtDur(secs)}`);

function findEspialBin() {
    return GLib.find_program_in_path('espial') ??
        GLib.build_filenamev([GLib.get_home_dir(), '.local', 'bin', 'espial']);
}

function makeSwitch(active, accessibleName, onToggle) {
    let state = Boolean(active);
    const track = new St.Button({
        style_class: state ? 'esp-switch esp-switch-on' : 'esp-switch',
        can_focus: true,
        toggle_mode: true,
        checked: state,
        accessible_name: accessibleName,
        y_align: CENTER,
    });
    const knob = new St.Widget({
        style_class: 'esp-switch-knob',
        x_align: state ? END : START,
        x_expand: true,
        y_align: CENTER,
    });
    track.set_child(knob);
    track.connect('clicked', () => {
        state = !state;
        track.checked = state;
        track.style_class = state ? 'esp-switch esp-switch-on' : 'esp-switch';
        knob.x_align = state ? END : START;
        onToggle(state);
    });
    return track;
}

// ------------------------------------------------------------ indicator

const QuotaIndicator = GObject.registerClass(
class QuotaIndicator extends PanelMenu.Button {
    _init(ext, settings) {
        super._init(0.5, 'Espial');
        this._ext = ext;
        this._settings = settings;
        this._bin = findEspialBin();
        this._missingBin = false;
        this._cancellable = new Gio.Cancellable();
        this._procs = new Set();
        this._espialIcon = Gio.FileIcon.new(
            Gio.File.new_for_path(`${ext.path}/icons/espial-symbolic.svg`)
        );
        this._data = null;
        this._lastRaw = null;
        this._lastFailure = null;
        this._failure = null;
        this._busy = false;
        this._pendingRefresh = false;
        this._pendingLive = false;
        this._checking = false;
        this._view = 'quota'; // 'quota' | 'settings' | 'usage'
        this._lastRenderedView = 'quota';
        this._usagePeriod = 'today'; // 'today' | 'week' | 'month'
        this._usageProvider = null; // null | 'antigravity' | 'claude' | 'codex'
        this._usageCache = new Map();
        this._usageLoading = false;
        this._usageScanCount = 0;
        this._usageError = null;
        this._usageReqId = 0;
        this._pendingUsageMonitorReload = false;
        this._usageShowAllModels = false;
        this._usageShowAllDays = false;
        this._copiedTimer = 0;
        this._copiedActive = false;
        this._notifiedBudgetDate = new Map();
        this._expanded = new Set();
        this._seenLeft = new Map();
        this._seenError = new Map();
        this._notified = new Map();
        this._notifiedResets = new Set();
        this._themeMode = null;
        this._monitors = [];
        this._monitorDebounceId = 0;
        this._scrollIdleId = 0;
        this._uiTickTimer = 0;
        this._resetTimer = 0;
        this._hasMenuData = false;

        // Top bar layout
        const box = new St.BoxLayout({style_class: 'panel-status-menu-box esp-panel'});
        this._icon = new St.Icon({
            gicon: this._espialIcon,
            style_class: 'system-status-icon',
        });
        box.add_child(this._icon);
        this._panelItems = new St.BoxLayout({style_class: 'esp-panel-items', y_align: CENTER});
        box.add_child(this._panelItems);
        this.add_child(box);

        this.menu.box.add_style_class_name('esp-menu');

        // Adaptive dark/light theme detection
        this._ifaceSettings = new Gio.Settings({schema_id: 'org.gnome.desktop.interface'});
        this._ifaceSig = this._ifaceSettings.connect('changed::color-scheme', () => this._syncTheme());
        this._themeCtx = St.ThemeContext.get_for_stage(global.stage);
        this._themeCtxSig = this._themeCtx.connect('changed', () => this._syncTheme());

        this._settingsSig = this._settings.connect('changed', (_s, key) => {
            if (key === 'panel-position')
                return;
            this._renderPanel();
            if (this.menu.isOpen && this._view === 'quota')
                this._renderMenu();
        });

        this._openStateSig = this.menu.connect('open-state-changed', (_m, open) => {
            if (open) {
                this._syncTheme();
                this._renderMenu();
                this._startUiTick();
                this.refresh(false);
            } else {
                this._stopUiTick();
                this._view = 'quota';
                this._copiedActive = false;
            }
        });

        this._setupMonitors();
        this._syncTheme();
        this._renderPanel();
        this._renderMenu();
        this.refresh(false);
    }

    _startUiTick() {
        if (this._uiTickTimer)
            return;
        this._uiTickTimer = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, UI_TICK_SECS, () => {
            if (!this.menu.isOpen) {
                this._uiTickTimer = 0;
                return GLib.SOURCE_REMOVE;
            }
            if (this._view === 'quota')
                this._renderMenu();
            return GLib.SOURCE_CONTINUE;
        });
    }

    _stopUiTick() {
        if (this._uiTickTimer) {
            GLib.source_remove(this._uiTickTimer);
            this._uiTickTimer = 0;
        }
    }

    _scheduleNextResetWakeup(data) {
        if (this._resetTimer) {
            GLib.source_remove(this._resetTimer);
            this._resetTimer = 0;
        }
        const now = nowSecs();
        let earliest = Infinity;
        for (const acc of data?.accounts ?? []) {
            if (acc.hidden || !acc.offline)
                continue;
            for (const w of acc.windows ?? []) {
                if (w.resets_at && w.resets_at > now && w.resets_at < earliest)
                    earliest = w.resets_at;
            }
        }
        if (!Number.isFinite(earliest))
            return;
        const delay = Math.max(2, earliest - now + 2);
        this._resetTimer = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, delay, () => {
            this._resetTimer = 0;
            this.refresh(false);
            return GLib.SOURCE_REMOVE;
        });
    }

    // ---------------------------------------------------- theme & file monitors

    _syncTheme() {
        let dark = this._ifaceSettings.get_string('color-scheme') !== 'prefer-light';
        const hostBox =
            Main.panel.statusArea.quickSettings?.menu?.box ??
            Main.panel.statusArea.dateMenu?.menu?.box ??
            null;
        if (hostBox) {
            try {
                const node = hostBox.get_theme_node();
                let bg = node.get_background_color();
                if (bg.alpha <= 20 && typeof node.get_background_gradient === 'function') {
                    const [gradType, gradStart] = node.get_background_gradient();
                    if (gradType !== St.GradientType.NONE && gradStart?.alpha > 20)
                        bg = gradStart;
                }
                if (bg.alpha > 20) {
                    const lum = (0.2126 * bg.red + 0.7152 * bg.green + 0.0722 * bg.blue) / 255;
                    dark = lum < 0.5;
                }
            } catch {
                // fallback to color-scheme (default dark Shell unless prefer-light)
            }
        }
        const next = dark ? 'dark' : 'light';
        if (this._themeMode === next)
            return;
        this._themeMode = next;
        if (dark) {
            this.menu.box.remove_style_class_name('esp-light');
            this.menu.box.add_style_class_name('esp-dark');
        } else {
            this.menu.box.remove_style_class_name('esp-dark');
            this.menu.box.add_style_class_name('esp-light');
        }
    }

    _setupMonitors() {
        const cfgHome = GLib.getenv('XDG_CONFIG_HOME') ||
            GLib.build_filenamev([GLib.get_home_dir(), '.config']);
        const dataHome = GLib.getenv('XDG_DATA_HOME') ||
            GLib.build_filenamev([GLib.get_home_dir(), '.local', 'share']);
        for (const dirPath of [
            GLib.build_filenamev([cfgHome, 'espial']),
            GLib.build_filenamev([dataHome, 'espial']),
        ]) {
            try {
                const file = Gio.File.new_for_path(dirPath);
                const mon = file.monitor_directory(Gio.FileMonitorFlags.NONE, this._cancellable);
                const sig = mon.connect('changed', (_m, f, _o, ev) => {
                    if (ev === Gio.FileMonitorEvent.ATTRIBUTE_CHANGED)
                        return;
                    const name = f?.get_basename() ?? '';
                    if (name !== 'config.json' && name !== 'state.json' && name !== 'usage-cache.json')
                        return;
                    if (name === 'usage-cache.json' && this._usageScanCount === 0)
                        this._pendingUsageMonitorReload = true;
                    this._scheduleMonitorRefresh();
                });
                this._monitors.push({mon, sig});
            } catch {
                // directory may not exist yet
            }
        }
    }

    _scheduleMonitorRefresh() {
        if (this._monitorDebounceId)
            GLib.source_remove(this._monitorDebounceId);
        this._monitorDebounceId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 250, () => {
            this._monitorDebounceId = 0;
            if (this._pendingUsageMonitorReload) {
                this._pendingUsageMonitorReload = false;
                if (this._usageScanCount === 0) {
                    this._usageCache.clear();
                    if (this.menu.isOpen && this._view === 'usage')
                        this._loadUsageOverview(false);
                }
            }
            this.refresh(false);
            return GLib.SOURCE_REMOVE;
        });
    }

    // ---------------------------------------------------- data

    refresh(live) {
        if (this._busy) {
            this._pendingRefresh = true;
            this._pendingLive ||= live;
            return;
        }
        this._busy = true;
        this._checking = live;
        if (live && this.menu.isOpen)
            this._renderMenu();
        const args = live ? ['--live', '--json', '--all'] : ['--json', '--cached', '--all'];
        this._run(args, (ok, out, err) => {
            this._busy = false;
            this._checking = false;
            let changed = false;
            try {
                if (!ok)
                    throw new Error(err?.trim() || 'command failed');
                if (!out)
                    throw new Error(err?.trim() || 'no output');
                const data = JSON.parse(out);
                this._missingBin = false;
                this._alert(data);
                this._scheduleNextResetWakeup(data);
                this._data = data;
                this._failure = null;
                changed = out !== this._lastRaw || this._lastFailure !== null;
                this._lastRaw = out;
                this._lastFailure = null;
            } catch (e) {
                this._bin = findEspialBin();
                this._missingBin = !GLib.file_test(this._bin, GLib.FileTest.IS_EXECUTABLE);
                const msg = this._missingBin
                    ? 'The `espial` CLI binary was not found in PATH or ~/.local/bin.'
                    : `Can't read espial: ${e.message}`;
                changed = this._lastFailure !== msg;
                this._failure = msg;
                this._lastFailure = msg;
            }
            if (changed || live)
                this._render();
            if (this._pendingRefresh) {
                const nextLive = this._pendingLive;
                this._pendingRefresh = false;
                this._pendingLive = false;
                this.refresh(nextLive);
            }
        });
    }

    _run(args, done) {
        let proc;
        try {
            proc = Gio.Subprocess.new(
                [this._bin, ...args],
                Gio.SubprocessFlags.STDOUT_PIPE | Gio.SubprocessFlags.STDERR_PIPE
            );
        } catch (e) {
            done(false, null, e.message);
            return;
        }
        this._procs.add(proc);
        let timedOut = false;
        const timeoutId = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, SUBPROC_TIMEOUT_SECS, () => {
            timedOut = true;
            try {
                proc.force_exit();
            } catch {
                // ignore if already exited
            }
            return GLib.SOURCE_REMOVE;
        });
        proc.communicate_utf8_async(null, this._cancellable, (p, res) => {
            GLib.source_remove(timeoutId);
            this._procs.delete(p);
            let ok = false;
            let out = null;
            let err = null;
            try {
                [, out, err] = p.communicate_utf8_finish(res);
                ok = !timedOut && p.get_successful();
                if (timedOut && !err)
                    err = 'timed out';
            } catch (e) {
                if (e.matches?.(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED))
                    return;
                err = e.message;
            }
            done(ok, out, err);
        });
    }

    _openTerminal(args) {
        const cmd = [this._bin, ...args].map(a => GLib.shell_quote(a)).join(' ');
        const script = `${cmd}; echo; read -r -p "Press Enter to close this window… " _`;
        const candidates = [];
        try {
            const termSettings = new Gio.Settings({schema_id: 'org.gnome.desktop.default-applications.terminal'});
            const exec = termSettings.get_string('exec');
            const execArg = termSettings.get_string('exec-arg') || '-e';
            if (exec)
                candidates.push([exec, [exec, execArg, 'bash', '-c', script]]);
        } catch {
            // default terminal schema unavailable
        }
        candidates.push(
            ['ptyxis', ['ptyxis', '--', 'bash', '-c', script]],
            ['kgx', ['kgx', '--', 'bash', '-c', script]],
            ['gnome-terminal', ['gnome-terminal', '--', 'bash', '-c', script]],
            ['x-terminal-emulator', ['x-terminal-emulator', '-e', 'bash', '-c', script]],
            ['kitty', ['kitty', 'bash', '-c', script]],
            ['alacritty', ['alacritty', '-e', 'bash', '-c', script]]
        );
        const found = candidates.find(([bin]) => GLib.find_program_in_path(bin));
        if (!found) {
            Main.notify('Espial', `Run in a terminal: ${cmd}`);
            this.menu.close();
            return;
        }
        try {
            Gio.Subprocess.new(found[1], Gio.SubprocessFlags.NONE);
        } catch (e) {
            Main.notify('Espial', `Couldn't open terminal: ${e.message}`);
        }
        this.menu.close();
    }

    _allAccounts() {
        return this._data?.accounts ?? [];
    }

    _visibleAccounts() {
        return this._allAccounts().filter(a => !a.hidden);
    }

    // ---------------------------------------------------- notifications

    _notify(topic, title, body) {
        const now = nowSecs();
        if (now - (this._notified.get(topic) ?? 0) < 3600)
            return;
        this._notified.set(topic, now);
        Main.notify(title, body);
    }

    _alert(data) {
        const enabled = this._settings.get_boolean('notifications-enabled');
        const allowLow = enabled && this._settings.get_boolean('notify-low-quota');
        const allowResets = enabled && this._settings.get_boolean('notify-resets');
        const allowAuth = enabled && this._settings.get_boolean('notify-auth');
        const now = nowSecs();

        for (const acc of data.accounts ?? []) {
            if (acc.hidden)
                continue;
            for (const w of acc.windows ?? []) {
                if (!isMain(w))
                    continue;
                const key = `${acc.id}/${w.group ?? ''}/${w.name}`;
                const prev = this._seenLeft.get(key);
                this._seenLeft.set(key, w.left_pct);
                if (prev === undefined || acc.offline)
                    continue;
                const what = `${w.group ? `${w.group} ` : ''}${w.name === '5h' ? '5-hour' : 'weekly'}`;
                const when = w.resets_at ? `Resets ${fmtClock(w.resets_at)} (${fmtIn(w.resets_at - now)}).` : '';
                const left = w.left_pct;
                if (allowLow && prev > 0 && left <= 0)
                    this._notify(`${key}/0`, `${acc.label} is out of ${what} quota`, `Switch to another account. ${when}`.trim());
                else if (allowLow && prev >= 5 && left < 5)
                    this._notify(`${key}/5`, `${acc.label}: ${pct(left)} of ${what} quota left`, when);
                else if (allowLow && prev >= 20 && left < 20)
                    this._notify(`${key}/20`, `${acc.label}: ${pct(left)} of ${what} quota left`, when);
                else if (allowResets && prev < 50 && left >= 95)
                    this._notify(`${key}/reset`, `${acc.label} is back`, `The ${what} quota reset: ${pct(left)} left.`);
            }
            if (allowResets) {
                for (const r of usableResets(acc)) {
                    if (!r.expires_at)
                        continue;
                    const leftSecs = r.expires_at - now;
                    const when = `expires ${fmtClock(r.expires_at)} (${fmtIn(leftSecs)})`;
                    const key2h = `${acc.id}/${r.label}/${r.expires_at}/2h`;
                    const key24h = `${acc.id}/${r.label}/${r.expires_at}/24h`;
                    if (leftSecs > 0 && leftSecs < 2 * 3600 && !this._notifiedResets.has(key2h)) {
                        this._notifiedResets.add(key2h);
                        this._notifiedResets.add(key24h);
                        Main.notify(`Free reset for ${acc.label} ${when}`, 'Use it before then.');
                    } else if (leftSecs > 0 && leftSecs < 24 * 3600 && !this._notifiedResets.has(key24h)) {
                        this._notifiedResets.add(key24h);
                        Main.notify(`Free reset for ${acc.label} ${when}`, 'Use it before it expires.');
                    }
                }
            }
            const before = this._seenError.get(acc.id);
            const signIn = needsSignIn(acc);
            this._seenError.set(acc.id, signIn);
            if (allowAuth && before === false && signIn)
                this._notify(`${acc.id}/signin`, `${acc.label} needs signing in again`, 'Open Espial and click "Sign in again".');
        }

        if (enabled && this._settings.get_boolean('notify-budget')) {
            const utDate = data?.usage_today?.date ?? '';
            if (utDate) {
                for (const b of budgetProgress(data)) {
                    if (b.crossed && this._notifiedBudgetDate.get(b.kind) !== utDate) {
                        this._notifiedBudgetDate.set(b.kind, utDate);
                        Main.notify(
                            `${b.label} budget reached`,
                            `Used ${b.usedText} of ${b.limitText} today (${b.pct}%).`
                        );
                    }
                }
            }
        }
    }

    // ---------------------------------------------------- top bar

    _render() {
        this._renderPanel();
        if (this.menu.isOpen || this.menu.isEmpty() || (!this._hasMenuData && (this._data !== null || this._failure !== null)))
            this._renderMenu();
    }

    _renderPanel() {
        this._panelItems.destroy_all_children();
        const all = this._allAccounts();
        const accounts = this._visibleAccounts();

        if (this._failure) {
            this._panelItems.add_child(panelLabel('!', 'esp-panel-name'));
            this._icon.opacity = 255;
            this.accessible_name = `Espial: ${this._failure}`;
            return;
        }
        if (!all.length) {
            this._panelItems.add_child(panelLabel('…', 'esp-panel-name'));
            this._icon.opacity = 170;
            this.accessible_name = 'Espial: no accounts configured';
            return;
        }
        if (!accounts.length) {
            this._icon.opacity = 165;
            this.accessible_name = 'Espial: all accounts hidden';
            return;
        }

        const style = this._settings.get_string('panel-style');
        const showResets = this._settings.get_boolean('show-panel-resets');
        let attention = false;
        const a11ySummary = [];

        if (showResets && style !== 'icon') {
            const freeResets = accounts.reduce(
                (n, a) => n + usableResets(a).reduce((m, r) => m + (r.count ?? 1), 0),
                0
            );
            if (freeResets > 0) {
                this._panelItems.add_child(panelLabel(`↺${freeResets}`, 'esp-panel-resets'));
                attention = true;
            }
        }

        if (style === 'icon') {
            attention = accounts.some(a =>
                needsSignIn(a) ||
                (hasHeadroom(a) && !a.error && a.headroom < 15) ||
                (hasBalance(a) && !a.error && (a.blocked || a.balance.remaining <= 0))
            );
            this._icon.opacity = attention ? 255 : 195;
            this.accessible_name = 'Espial quota monitor';
            return;
        }

        const services = resolveServices(this._data);
        const servicesWithPanelWarn = new Set();
        for (const s of services) {
            const mine = accounts.filter(a => a.provider === s.id);
            if (!mine.length)
                continue;
            const bestAcc = selectBestAccount(mine);
            const hasPct = bestAcc ? hasHeadroom(bestAcc) : false;
            const hasBal = bestAcc ? hasBalance(bestAcc) : false;
            const best = hasPct ? bestAcc.headroom : null;

            if (style === 'dots') {
                if (!bestAcc || (hasPct && best < 15) || (!hasPct && (!hasBal || balanceLevel(bestAcc) === 'low'))) {
                    this._panelItems.add_child(warnIcon(11, 'esp-low'));
                    servicesWithPanelWarn.add(s.id);
                    attention = true;
                } else {
                    const lvl = hasPct ? level(best) : balanceLevel(bestAcc);
                    const dotClass = `esp-bg-panel-${lvl}`;
                    this._panelItems.add_child(new St.Widget({
                        style_class: `esp-panel-dot ${dotClass}`,
                        y_align: CENTER,
                    }));
                }
                const summary = hasPct
                    ? pct(best)
                    : hasBal
                        ? fmtBalance(bestAcc.balance, {short: true})
                        : 'warning';
                a11ySummary.push(`${s.title} ${summary}`);
                continue;
            }

            const item = new St.BoxLayout({style_class: 'esp-panel-item', y_align: CENTER});
            item.add_child(panelLabel(s.tag, 'esp-panel-name'));

            if (!bestAcc || (!hasPct && !hasBal)) {
                item.add_child(warnIcon(13, 'esp-low'));
                servicesWithPanelWarn.add(s.id);
                attention = true;
                a11ySummary.push(`${s.title} needs sign-in`);
            } else if (!hasPct && hasBal) {
                const lvl = balanceLevel(bestAcc);
                const text = fmtBalance(bestAcc.balance, {short: true});
                const v = panelLabel(text, `esp-panel-pct esp-${lvl}`);
                if (bestAcc.offline || bestAcc.error)
                    v.add_style_class_name('esp-panel-muted');
                item.add_child(v);
                attention ||= lvl === 'low';
                a11ySummary.push(`${s.title} ${fmtBalance(bestAcc.balance)}`);
            } else if (style === 'min') {
                const v = panelLabel(pct(best), `esp-panel-pct esp-${level(best)}`);
                if (bestAcc.offline || bestAcc.error)
                    v.add_style_class_name('esp-panel-muted');
                item.add_child(v);
                attention ||= best < 15;
                a11ySummary.push(`${s.title} ${pct(best)}`);
            } else {
                const group = bestPool(bestAcc);
                const w5 = windowOf(bestAcc, group, '5h');
                const ww = windowOf(bestAcc, group, 'week');
                const values = [w5, ww].filter(Boolean);
                const nums = new St.BoxLayout({style_class: 'esp-panel-nums', y_align: CENTER});
                item.add_child(nums);
                values.forEach((w, i) => {
                    if (i > 0)
                        nums.add_child(panelLabel('/', 'esp-panel-sep'));
                    const last = i === values.length - 1;
                    const text = `${Math.round(w.left_pct)}${last ? '%' : ''}`;
                    const value = panelLabel(text, `esp-panel-pct esp-${level(w.left_pct)}`);
                    if (bestAcc.offline || bestAcc.error)
                        value.add_style_class_name('esp-panel-muted');
                    nums.add_child(value);
                });
                if (!values.length) {
                    const fallback = panelLabel(pct(best), `esp-panel-pct esp-${level(best)}`);
                    if (bestAcc.offline || bestAcc.error)
                        fallback.add_style_class_name('esp-panel-muted');
                    nums.add_child(fallback);
                }
                attention ||= best < 15;
                a11ySummary.push(`${s.title} ${panelNumbers(bestAcc)}`);
            }
            this._panelItems.add_child(item);
        }

        const extraSignIns = accounts.filter(a => needsSignIn(a) && !servicesWithPanelWarn.has(a.provider)).length;
        if (extraSignIns) {
            const warn = new St.BoxLayout({style_class: 'esp-panel-item', y_align: CENTER});
            warn.add_child(warnIcon(13, 'esp-low'));
            warn.add_child(panelLabel(`${extraSignIns}`, 'esp-panel-pct esp-low'));
            this._panelItems.add_child(warn);
            attention = true;
        }
        if (this._settings.get_boolean('show-panel-tokens')) {
            const tokToday = this._data?.usage_today?.total_tokens;
            if (typeof tokToday === 'number' && Number.isFinite(tokToday) && tokToday > 0) {
                const tokStr = fmtTokensCompact(tokToday);
                this._panelItems.add_child(panelLabel(tokStr, 'esp-panel-tokens'));
                a11ySummary.push(`Today ${tokStr} tokens`);
            }
        }
        this._icon.opacity = attention ? 255 : 195;
        this.accessible_name = a11ySummary.length ? `Espial: ${a11ySummary.join(', ')}` : 'Espial';
    }

    // ---------------------------------------------------- menu shell

    _renderMenu() {
        const sameView = this._lastRenderedView === this._view;
        this._lastRenderedView = this._view;
        if (this._data !== null || this._failure !== null)
            this._hasMenuData = true;
        const vadj = (sameView && this._scroll) ? (this._scroll.vadjustment ?? this._scroll.vscroll?.adjustment) : null;
        const scrolled = vadj?.value ?? 0;
        this._inner?.destroy();
        this.menu.removeAll();
        const now = nowSecs();
        const all = this._allAccounts();
        const visible = this._visibleAccounts();

        this._addHeader(visible, now);

        const mon = Main.layoutManager.primaryMonitor;
        const maxSetting = this._settings.get_int('menu-max-height');
        const maxH = mon ? Math.min(maxSetting, Math.round(mon.height * 0.72)) : maxSetting;

        this._inner = new PopupMenu.PopupMenuSection();
        this._scroll = new St.ScrollView({
            style_class: 'esp-scroll',
            style: `max-height: ${maxH}px;`,
            hscrollbar_policy: St.PolicyType.NEVER,
            vscrollbar_policy: St.PolicyType.AUTOMATIC,
            overlay_scrollbars: true,
            x_expand: true,
            y_expand: true,
        });
        if (this._scroll.set_child)
            this._scroll.set_child(this._inner.actor);
        else
            this._scroll.add_actor(this._inner.actor);

        const holder = new PopupMenu.PopupMenuSection();
        holder.actor.add_child(this._scroll);
        this.menu.addMenuItem(holder);

        const bodyItem = new PopupMenu.PopupBaseMenuItem({reactive: false, can_focus: false});
        const body = vbox({x_expand: true, style_class: 'esp-body'});
        bodyItem.add_child(body);
        this._inner.addMenuItem(bodyItem);

        if (this._view === 'settings')
            this._renderSettingsBody(body, all);
        else if (this._view === 'usage')
            this._renderUsageBody(body);
        else
            this._renderQuotaBody(body, all, visible, now);

        this._addFooter(all, visible);

        if (scrolled > 0 && vadj !== null) {
            if (this._scrollIdleId)
                GLib.source_remove(this._scrollIdleId);
            this._scrollIdleId = GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, () => {
                this._scrollIdleId = 0;
                const adj = this._scroll?.vadjustment ?? this._scroll?.vscroll?.adjustment;
                if (adj)
                    adj.value = scrolled;
                return GLib.SOURCE_REMOVE;
            });
        }
    }

    _addHeader(visible, now) {
        const headItem = new PopupMenu.PopupBaseMenuItem({
            reactive: false,
            can_focus: false,
            style_class: 'esp-head',
        });
        const head = new St.BoxLayout({x_expand: true, style_class: 'esp-head-left', y_align: CENTER});

        if (this._view === 'settings') {
            const backBtn = new St.Button({
                style_class: 'esp-icon-btn',
                child: new St.Icon({icon_name: 'go-previous-symbolic', icon_size: 16}),
                accessible_name: 'Back to quota',
                can_focus: true,
            });
            backBtn.connect('clicked', () => {
                this._view = 'quota';
                this._renderMenu();
            });
            head.add_child(backBtn);
            head.add_child(label('Settings', 'esp-title', {x_expand: true}));

            const fullBtn = new St.Button({
                label: 'Preferences…',
                style_class: 'esp-small-btn',
                can_focus: true,
                y_align: CENTER,
            });
            fullBtn.connect('clicked', () => {
                this.menu.close();
                this._ext.openPreferences();
            });
            head.add_child(fullBtn);
        } else if (this._view === 'usage') {
            const backBtn = new St.Button({
                style_class: 'esp-icon-btn',
                child: new St.Icon({icon_name: 'go-previous-symbolic', icon_size: 16}),
                accessible_name: 'Back to quota',
                can_focus: true,
            });
            backBtn.connect('clicked', () => {
                this._view = 'quota';
                this._copiedActive = false;
                this._renderMenu();
            });
            head.add_child(backBtn);
            head.add_child(label('Usage', 'esp-title', {x_expand: true}));

            const ov = this._currentUsageOverview();
            let meta = '';
            if (this._usageLoading)
                meta = 'Loading…';
            else if (ov?.since && ov?.until)
                meta = ov.since === ov.until ? fmtShortDate(ov.until, ov.until) : `${fmtShortDate(ov.since)} – ${fmtShortDate(ov.until)}`;
            if (meta)
                head.add_child(label(meta, 'esp-tiny esp-subtle esp-tnum'));
        } else {
            head.add_child(new St.Icon({
                gicon: this._espialIcon,
                icon_size: 16,
                y_align: CENTER,
            }));
            head.add_child(label('Espial', 'esp-title', {x_expand: true}));

            const newest = Math.max(0, ...visible.map(a => (a.offline ? 0 : a.updated_at ?? 0)));
            const status = this._checking ? 'Checking…' : newest ? `Updated ${fmtAgo(now - newest)}` : '';
            if (status)
                head.add_child(label(status, 'esp-tiny esp-subtle esp-tnum'));

            const right = new St.BoxLayout({style_class: 'esp-head-right', y_align: CENTER});
            const refreshBtn = new St.Button({
                style_class: 'esp-icon-btn',
                child: new St.Icon({icon_name: 'view-refresh-symbolic', icon_size: 15}),
                accessible_name: 'Check all accounts now',
                can_focus: true,
            });
            refreshBtn.connect('clicked', () => this.refresh(true));
            right.add_child(refreshBtn);

            const gearBtn = new St.Button({
                style_class: 'esp-icon-btn esp-settings-btn',
                child: new St.Icon({icon_name: 'emblem-system-symbolic', icon_size: 15}),
                accessible_name: 'Settings',
                can_focus: true,
            });
            gearBtn.connect('clicked', () => {
                this._view = 'settings';
                this._renderMenu();
            });
            right.add_child(gearBtn);
            head.add_child(right);
        }

        headItem.add_child(head);
        this.menu.addMenuItem(headItem);
    }

    _addFooter(all, visible) {
        if (this._view === 'settings' || this._missingBin)
            return;
        if (this._view === 'usage') {
            this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
            const footItem = new PopupMenu.PopupBaseMenuItem({
                reactive: false,
                can_focus: false,
                style_class: 'esp-footer-bar',
            });
            const row = new St.BoxLayout({x_expand: true, y_align: CENTER});
            const ov = this._currentUsageOverview();

            const copyInner = new St.BoxLayout({style_class: 'esp-btn-inner', y_align: CENTER});
            copyInner.add_child(new St.Icon({
                icon_name: this._copiedActive ? 'object-select-symbolic' : 'edit-copy-symbolic',
                icon_size: 13,
                y_align: CENTER,
            }));
            copyInner.add_child(label(this._copiedActive ? 'Copied' : 'Copy summary', 'esp-small esp-semi'));
            const copyBtn = new St.Button({
                child: copyInner,
                style_class: 'esp-footer-btn esp-copy-btn',
                accessible_name: 'Copy Markdown usage summary',
                can_focus: true,
                reactive: Boolean(ov),
                opacity: ov ? 255 : 120,
                y_align: CENTER,
            });
            copyBtn.connect('clicked', () => this._copyUsageSummary(ov));
            row.add_child(copyBtn);

            row.add_child(new St.Widget({x_expand: true}));

            const refreshInner = new St.BoxLayout({style_class: 'esp-btn-inner', y_align: CENTER});
            refreshInner.add_child(new St.Icon({icon_name: 'view-refresh-symbolic', icon_size: 13, y_align: CENTER}));
            refreshInner.add_child(label(this._usageLoading ? 'Scanning…' : 'Refresh', 'esp-small esp-semi'));
            const refreshBtn = new St.Button({
                child: refreshInner,
                style_class: 'esp-footer-btn esp-usage-refresh-btn',
                accessible_name: 'Rescan local usage logs now',
                can_focus: true,
                y_align: CENTER,
            });
            refreshBtn.connect('clicked', () => this._loadUsageOverview(true));
            row.add_child(refreshBtn);

            footItem.add_child(row);
            this.menu.addMenuItem(footItem);
            return;
        }
        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        const footItem = new PopupMenu.PopupBaseMenuItem({
            reactive: false,
            can_focus: false,
            style_class: 'esp-footer-bar',
        });
        const row = new St.BoxLayout({x_expand: true, y_align: CENTER});

        const addContent = new St.BoxLayout({style_class: 'esp-btn-inner', y_align: CENTER});
        addContent.add_child(new St.Icon({icon_name: 'list-add-symbolic', icon_size: 14, y_align: CENTER}));
        addContent.add_child(label('Add account', 'esp-small esp-semi'));
        const addBtn = new St.Button({
            child: addContent,
            style_class: 'esp-footer-btn',
            accessible_name: 'Add account',
            can_focus: true,
            y_align: CENTER,
        });
        addBtn.connect('clicked', () => this._openTerminal(['add']));
        row.add_child(addBtn);

        row.add_child(new St.Widget({x_expand: true}));

        const hiddenCount = all.filter(a => a.hidden).length;
        if (hiddenCount > 0) {
            const pill = new St.Button({
                label: `${hiddenCount} hidden · Show`,
                style_class: 'esp-small-btn esp-muted esp-tnum',
                can_focus: true,
                y_align: CENTER,
            });
            pill.connect('clicked', () => {
                this._view = 'settings';
                this._renderMenu();
            });
            row.add_child(pill);
        } else if (!visible.length && !all.length) {
            row.add_child(label('CLI: espial add', 'esp-tiny esp-subtle'));
        }

        footItem.add_child(row);
        this.menu.addMenuItem(footItem);
    }

    // ---------------------------------------------------- quota view

    _renderQuotaBody(body, all, visible, now) {
        if (this._failure) {
            const errBox = vbox({style_class: 'esp-banner esp-banner-error', style: 'spacing: 8px;'});
            errBox.add_child(wrap(this._failure, 'esp-small esp-low-text', TEXT_W - 24));
            if (this._missingBin) {
                errBox.add_child(wrap('Install the espial binary into ~/.local/bin or PATH, then click Refresh.', 'esp-tiny esp-muted', TEXT_W - 24));
                const guideBtn = new St.Button({
                    label: 'Open Install Guide',
                    style_class: 'esp-pill-btn',
                    accessible_name: 'Open Espial installation guide',
                    x_align: START,
                    can_focus: true,
                });
                guideBtn.connect('clicked', () => {
                    this.menu.close();
                    Gio.AppInfo.launch_default_for_uri(INSTALL_DOCS_URL, null);
                });
                errBox.add_child(guideBtn);
            }
            body.add_child(errBox);
            return;
        }
        if (!this._data) {
            body.add_child(label('Loading quota…', 'esp-small esp-muted'));
            return;
        }
        if (!all.length) {
            const empty = vbox({style_class: 'esp-provider-card', style: 'padding: 16px;'});
            empty.add_child(label('No accounts configured yet', 'esp-semi'));
            empty.add_child(wrap('Click "Add account" below to connect a provider (Codex, Claude, Z.ai, OpenRouter, DeepSeek, Kimi, or custom), or sign in inside Antigravity.', 'esp-small esp-muted', TEXT_W - 32));
            body.add_child(empty);
            return;
        }
        if (!visible.length) {
            const card = vbox({style_class: 'esp-provider-card', style: 'padding: 16px; spacing: 8px;'});
            card.add_child(label('All accounts are currently hidden', 'esp-semi'));
            card.add_child(wrap('Use Settings to show one or more accounts again.', 'esp-small esp-muted', TEXT_W - 32));
            const showBtn = new St.Button({
                label: 'Open Settings',
                style_class: 'esp-pill-btn',
                x_align: START,
                can_focus: true,
            });
            showBtn.connect('clicked', () => {
                this._view = 'settings';
                this._renderMenu();
            });
            card.add_child(showBtn);
            body.add_child(card);
            return;
        }

        const services = resolveServices(this._data);
        this._addUsageTodayStrip(body);
        this._addAdviceBanner(body, visible, services, now);
        this._addResetsBanner(body, visible, now);

        for (const s of services) {
            const mine = visible.filter(a => a.provider === s.id);
            if (!mine.length)
                continue;
            const rank = a => (a.error ? 2 : a.offline ? 1 : 0);
            mine.sort((a, b) =>
                rank(a) - rank(b) ||
                ((hasHeadroom(b) ? b.headroom : -1) - (hasHeadroom(a) ? a.headroom : -1)) ||
                ((hasBalance(b) ? b.balance.remaining : -1) - (hasBalance(a) ? a.balance.remaining : -1))
            );
            body.add_child(this._buildProviderCard(s, mine, now, services));
        }
    }

    /** Reactive clickable token summary card opening the interactive Usage analytics view. */
    _addUsageTodayStrip(body) {
        const card = usageTodayCard(this._data);
        if (!card)
            return;
        const inner = vbox({style_class: 'esp-usage-card-inner', x_expand: true});
        const row = new St.BoxLayout({style_class: 'esp-usage-card-row', y_align: CENTER, x_expand: true});
        row.add_child(label(card.left, 'esp-tiny esp-semi esp-tnum', {x_expand: true}));
        if (card.right)
            row.add_child(label(card.right, 'esp-tiny esp-subtle esp-tnum'));
        row.add_child(new St.Icon({
            icon_name: 'go-next-symbolic',
            icon_size: 13,
            style_class: 'esp-subtle',
            y_align: CENTER,
        }));
        inner.add_child(row);

        if (card.budgetBar) {
            const trackW = USAGE_INNER_W;
            const track = new St.Widget({
                style_class: 'esp-budget-micro',
                style: `width: ${trackW}px;`,
                x_align: START,
            });
            const fillW = Math.max(4, Math.round((trackW * card.budgetBar.pct) / 100));
            track.add_child(new St.Widget({
                style_class: `esp-budget-micro-fill esp-bg-${card.budgetBar.level}`,
                style: `width: ${fillW}px;`,
            }));
            inner.add_child(track);
        }

        const btn = new St.Button({
            style_class: 'esp-usage-card',
            child: inner,
            accessible_name: 'Open token usage analytics',
            can_focus: true,
            x_expand: true,
        });
        btn.connect('clicked', () => this._openUsageView());
        body.add_child(btn);
    }

    // ---------------------------------------------------- interactive usage analytics view

    _usageKey(period = this._usagePeriod, provider = this._usageProvider) {
        return `${period}|${provider ?? 'all'}`;
    }

    _currentUsageOverview() {
        return this._usageCache.get(this._usageKey()) ?? null;
    }

    _openUsageView() {
        this._view = 'usage';
        this._usageShowAllModels = false;
        this._usageShowAllDays = false;
        this._copiedActive = false;
        this._usageError = null;
        const cached = this._currentUsageOverview();
        if (!cached)
            this._loadUsageOverview(false);
        this._renderMenu();
    }

    _loadUsageOverview(forceScan) {
        const key = this._usageKey();
        if (!forceScan && this._usageCache.has(key)) {
            this._usageLoading = false;
            this._usageError = null;
            if (this.menu.isOpen && this._view === 'usage')
                this._renderMenu();
            return;
        }
        const reqId = ++this._usageReqId;
        this._usageLoading = true;
        if (forceScan)
            this._usageScanCount++;
        this._usageError = null;
        if (this.menu.isOpen && this._view === 'usage')
            this._renderMenu();

        const args = ['report', '--overview', `--${this._usagePeriod}`, '--format', 'json'];
        if (!forceScan)
            args.push('--cached');
        if (this._usageProvider)
            args.push('--provider', this._usageProvider);

        this._run(args, (ok, out, err) => {
            if (forceScan)
                this._usageScanCount = Math.max(0, this._usageScanCount - 1);
            if (reqId !== this._usageReqId)
                return;
            this._usageLoading = false;
            try {
                if (!ok)
                    throw new Error(err?.trim() || 'command failed');
                const parsed = JSON.parse(out || '{}');
                if (forceScan)
                    this._usageCache.clear();
                this._usageCache.set(key, parsed);
                this._usageError = null;
                if (forceScan)
                    this.refresh(false);
            } catch (e) {
                this._usageError = `Could not load usage analytics: ${e.message}`;
            }
            if (this.menu.isOpen && this._view === 'usage')
                this._renderMenu();
        });
    }

    _copyUsageSummary(overview) {
        const md = formatUsageMarkdown(overview);
        if (!md)
            return;
        try {
            const clip = St.Clipboard.get_default();
            clip.set_text(St.ClipboardType.CLIPBOARD, md);
        } catch {
            return;
        }
        this._copiedActive = true;
        if (this._copiedTimer)
            GLib.source_remove(this._copiedTimer);
        this._copiedTimer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 1800, () => {
            this._copiedTimer = 0;
            this._copiedActive = false;
            if (this.menu.isOpen && this._view === 'usage')
                this._renderMenu();
            return GLib.SOURCE_REMOVE;
        });
        if (this.menu.isOpen && this._view === 'usage')
            this._renderMenu();
    }

    _renderUsageBody(body) {
        // 1. Period switcher pills
        const periodSeg = new St.BoxLayout({style_class: 'esp-seg-group'});
        for (const [id, text] of [['today', 'Today'], ['week', '7d'], ['month', '30d']]) {
            const active = this._usagePeriod === id;
            const b = new St.Button({
                label: text,
                style_class: active
                    ? `esp-seg-btn esp-seg-btn-active esp-period-${id}`
                    : `esp-seg-btn esp-muted esp-period-${id}`,
                accessible_name: `Show ${text} usage`,
                x_expand: true,
                can_focus: true,
            });
            b.connect('clicked', () => {
                if (this._usagePeriod === id)
                    return;
                this._usagePeriod = id;
                this._usageShowAllModels = false;
                this._usageShowAllDays = false;
                this._copiedActive = false;
                this._usageError = null;
                this._loadUsageOverview(false);
            });
            periodSeg.add_child(b);
        }
        body.add_child(periodSeg);

        const ov = this._currentUsageOverview();

        // 2. Provider filter chips (only providers with data in this period)
        const availProviders = ov?.available_providers ?? [];
        if (availProviders.length > 0 || this._usageProvider) {
            const chipRow = new St.BoxLayout({style_class: 'esp-chip-row', y_align: CENTER});
            const addChip = (id, text) => {
                const active = this._usageProvider === id;
                const slug = id ?? 'all';
                const btn = new St.Button({
                    label: text,
                    style_class: active
                        ? `esp-filter-chip esp-filter-chip-active esp-chip-${slug}`
                        : `esp-filter-chip esp-chip-${slug}`,
                    accessible_name: `Filter usage by ${text}`,
                    can_focus: true,
                });
                btn.connect('clicked', () => {
                    if (this._usageProvider === id)
                        return;
                    this._usageProvider = id;
                    this._usageShowAllModels = false;
                    this._copiedActive = false;
                    this._usageError = null;
                    this._loadUsageOverview(false);
                });
                chipRow.add_child(btn);
            };
            addChip(null, 'All');
            for (const p of availProviders)
                addChip(p, usageProviderTitle(p));
            body.add_child(chipRow);
        }

        // 3. Loading / Error / Missing cache states
        if (this._usageError) {
            const errBox = vbox({style_class: 'esp-banner esp-banner-error'});
            errBox.add_child(wrap(this._usageError, 'esp-small esp-low-text', TEXT_W - 24));
            body.add_child(errBox);
            return;
        }
        if (!ov) {
            const loadingCard = vbox({style_class: 'esp-usage-section', style: 'padding: 16px 12px;'});
            loadingCard.add_child(label('Loading usage analytics…', 'esp-small esp-muted'));
            body.add_child(loadingCard);
            return;
        }
        if (!ov.cache_present) {
            const empty = vbox({style_class: 'esp-usage-section', style: 'padding: 14px 12px;'});
            empty.add_child(label('No usage cache yet', 'esp-semi'));
            empty.add_child(wrap('Scan local provider logs once to populate token analytics without touching prompt text or paths.', 'esp-tiny esp-muted', USAGE_INNER_W));
            const scanBtn = new St.Button({
                label: 'Scan local logs now',
                style_class: 'esp-pill-btn',
                x_align: START,
                can_focus: true,
            });
            scanBtn.connect('clicked', () => this._loadUsageOverview(true));
            empty.add_child(scanBtn);
            body.add_child(empty);
            return;
        }

        const tot = ov.totals ?? {};
        const totalTok = tot.total_tokens ?? 0;
        const delta = fmtDeltaPct(ov.comparison);
        const costFmt = fmtUsdEstimate(tot.estimated_cost_usd);
        const costValue = costFmt ?? (tot.unpriced_tokens > 0 ? 'Unpriced' : '—');
        const hitValue = typeof tot.cache_hit_pct === 'number' ? `${tot.cache_hit_pct.toFixed(1)}%` : '—';
        const stats = ov.stats ?? {};
        const coverage = pricingCoverageNote(ov);

        // 4. Headline 2x2 KPI Grid
        const kpiW = Math.floor((TEXT_W - 8) / 2);
        const makeKpi = (title, value, sub, subCls = 'esp-subtle') => {
            const card = vbox({style_class: 'esp-kpi-card', style: `width: ${kpiW}px;`, x_expand: true});
            card.add_child(label(title, 'esp-caption esp-muted'));
            card.add_child(label(value, 'esp-kpi-value'));
            card.add_child(label(sub, `esp-tiny ${subCls} esp-tnum`));
            return card;
        };
        const kpiGrid = vbox({style_class: 'esp-kpi-grid'});
        const kpiRow1 = new St.BoxLayout({style_class: 'esp-kpi-row'});
        kpiRow1.add_child(makeKpi('TOTAL TOKENS', fmtTokens(totalTok), delta.text, delta.cls));
        kpiRow1.add_child(makeKpi('API CALLS', fmtInt(tot.requests ?? 0), `${fmtTokens(stats.avg_tokens_per_request ?? 0)} avg / call`));
        kpiGrid.add_child(kpiRow1);

        const kpiRow2 = new St.BoxLayout({style_class: 'esp-kpi-row'});
        kpiRow2.add_child(makeKpi('CACHE HIT', hitValue, `${fmtTokens(tot.cache_read_tokens ?? 0)} from cache`));
        kpiRow2.add_child(makeKpi('EST. API VALUE', costValue, coverage, costFmt ? 'esp-subtle' : 'esp-muted'));
        kpiGrid.add_child(kpiRow2);
        body.add_child(kpiGrid);

        // 5. Optional Daily Budgets card
        const budgets = budgetProgress(this._data);
        if (budgets.length) {
            const bCard = vbox({style_class: 'esp-usage-section'});
            bCard.add_child(label('DAILY BUDGETS', 'esp-caption esp-muted'));
            for (const b of budgets) {
                const head = new St.BoxLayout({style_class: 'esp-meter-head', y_align: CENTER});
                head.add_child(label(b.label, 'esp-tiny esp-semi', {x_expand: true}));
                head.add_child(label(`${b.usedText} / ${b.limitText} (${b.pct}%)`, `esp-tiny esp-tnum esp-${b.level}-text`));
                bCard.add_child(head);
                const track = new St.Widget({
                    style_class: 'esp-bar-track',
                    style: `width: ${USAGE_INNER_W}px;`,
                    x_align: START,
                });
                const fw = Math.max(b.ratio > 0 ? 4 : 0, Math.round((USAGE_INNER_W * Math.min(1, b.ratio))));
                if (fw > 0) {
                    track.add_child(new St.Widget({
                        style_class: `esp-budget-fill esp-bg-${b.level}`,
                        style: `width: ${fw}px;`,
                    }));
                }
                bCard.add_child(track);
            }
            body.add_child(bCard);
        }

        if (totalTok <= 0) {
            const noneCard = vbox({style_class: 'esp-usage-section'});
            noneCard.add_child(label('No usage recorded in this window', 'esp-small esp-semi'));
            noneCard.add_child(wrap('Local logs have no tokens for this period and filter.', 'esp-tiny esp-muted', USAGE_INNER_W));
            body.add_child(noneCard);
            const chartDays = this._usagePeriod === 'today' ? (ov.recent_7d ?? []) : (ov.daily ?? []);
            if (chartDays.some(d => (d.total_tokens ?? 0) > 0))
                body.add_child(this._buildDailyActivityCard(ov, chartDays));
            return;
        }

        // 6. Token Composition Stacked Bar + Cache Savings Callout
        const compCard = vbox({style_class: 'esp-usage-section'});
        compCard.add_child(label('TOKEN COMPOSITION', 'esp-caption esp-muted'));
        const segDefs = [
            {id: 'cache_read', label: 'Cache read', value: tot.cache_read_tokens ?? 0, cls: 'esp-seg-cache-read'},
            {id: 'input', label: 'Fresh input', value: tot.input_tokens ?? 0, cls: 'esp-seg-input'},
            {id: 'cache_write', label: 'Cache write', value: tot.cache_write_tokens ?? 0, cls: 'esp-seg-cache-write'},
            {id: 'output', label: 'Output', value: tot.output_tokens ?? 0, cls: 'esp-seg-output'},
        ];
        const activeSegCount = segDefs.filter(d => (d.value ?? 0) > 0).length;
        const segGap = 2;
        const segAvailW = Math.max(0, USAGE_INNER_W - Math.max(0, activeSegCount - 1) * segGap);
        const segWidths = stackedSegmentWidths(segDefs, segAvailW, 5);
        const stackTrack = new St.BoxLayout({
            style_class: 'esp-stack-track esp-stack-row',
            style: `width: ${USAGE_INNER_W}px;`,
            x_align: START,
        });
        const visibleSegs = [];
        segDefs.forEach((def, idx) => {
            const w = segWidths[idx].width;
            if (w > 0)
                visibleSegs.push({def, w});
        });
        visibleSegs.forEach(({def, w}, pos) => {
            let capCls = '';
            if (visibleSegs.length === 1)
                capCls = ' esp-stack-seg-only';
            else if (pos === 0)
                capCls = ' esp-stack-seg-first';
            else if (pos === visibleSegs.length - 1)
                capCls = ' esp-stack-seg-last';
            stackTrack.add_child(new St.Widget({
                style_class: `esp-stack-seg ${def.cls}${capCls}`,
                style: `width: ${w}px;`,
            }));
        });
        compCard.add_child(stackTrack);

        const legW = Math.floor((USAGE_INNER_W - 24) / 2);
        for (const pair of [[segDefs[0], segDefs[1]], [segDefs[2], segDefs[3]]]) {
            const lRow = new St.BoxLayout({style_class: 'esp-legend-row', x_align: START});
            for (const def of pair) {
                const item = new St.BoxLayout({style_class: 'esp-legend-item', style: `width: ${legW}px;`, y_align: CENTER});
                item.add_child(new St.Widget({style_class: `esp-legend-dot ${def.cls}`, y_align: CENTER}));
                item.add_child(label(def.label, 'esp-tiny esp-muted', {x_expand: true}));
                const sp = totalTok > 0 ? ((def.value / totalTok) * 100).toFixed(1) : '0.0';
                item.add_child(label(`${fmtTokens(def.value)} · ${sp}%`, 'esp-tiny esp-semi esp-tnum'));
                lRow.add_child(item);
            }
            compCard.add_child(lRow);
        }

        const sav = ov.cache_savings ?? {};
        if ((sav.cache_read_tokens ?? 0) > 0) {
            const savedUsd = fmtUsdEstimate(sav.estimated_saved_usd);
            const savText = savedUsd
                ? `${fmtTokens(sav.cache_read_tokens)} from prompt cache · ${savedUsd} est. saved (priced models)`
                : `${fmtTokens(sav.cache_read_tokens)} served from prompt cache instead of fresh input`;
            const well = new St.Bin({style_class: 'esp-savings-well', x_expand: true, x_align: Clutter.ActorAlign.FILL});
            well.set_child(wrap(savText, 'esp-tiny esp-teal-text esp-tnum', USAGE_INNER_W - 22, {x_align: START}));
            compCard.add_child(well);
        }
        body.add_child(compCard);

        // 7. Pace & Baseline Strip
        const paceCard = vbox({style_class: 'esp-usage-section esp-pace-strip'});
        paceCard.add_child(label('TREND & PACE', 'esp-caption esp-muted'));
        const pRow1 = new St.BoxLayout({style_class: 'esp-pace-row', y_align: CENTER});
        pRow1.add_child(label(delta.text, `esp-tiny esp-semi ${delta.cls} esp-tnum`, {x_expand: true}));
        pRow1.add_child(label(`${stats.active_days ?? 0}/${stats.period_days ?? 1} active days`, 'esp-tiny esp-subtle esp-tnum'));
        paceCard.add_child(pRow1);

        const pRow2 = new St.BoxLayout({style_class: 'esp-pace-row', y_align: CENTER});
        const peakTxt = stats.peak_day
            ? `Peak: ${fmtShortDate(stats.peak_day.date, ov.until)} (${fmtTokens(stats.peak_day.total_tokens)})`
            : 'Peak: —';
        pRow2.add_child(label(peakTxt, 'esp-tiny esp-muted esp-tnum', {x_expand: true}));
        pRow2.add_child(label(`Avg ${fmtTokens(stats.avg_tokens_per_active_day ?? 0)} / day`, 'esp-tiny esp-subtle esp-tnum'));
        paceCard.add_child(pRow2);
        body.add_child(paceCard);

        // 8. Daily Activity Chart
        const chartDays = this._usagePeriod === 'today' ? (ov.recent_7d ?? []) : (ov.daily ?? []);
        if (chartDays.length)
            body.add_child(this._buildDailyActivityCard(ov, chartDays));

        // 9. By Provider
        if ((ov.providers ?? []).length) {
            const pCard = vbox({style_class: 'esp-usage-section'});
            pCard.add_child(label('BY PROVIDER', 'esp-caption esp-muted'));
            const maxP = Math.max(1, ...ov.providers.map(p => p.total_tokens ?? 0));
            for (const p of ov.providers) {
                const row = vbox({style_class: 'esp-model-row'});
                const head = new St.BoxLayout({style_class: 'esp-model-head', y_align: CENTER});
                head.add_child(label(usageProviderTitle(p.key), 'esp-small esp-semi', {x_expand: true}));
                const pCost = fmtUsdEstimate(p.estimated_cost_usd) ?? 'unpriced';
                const pHit = typeof p.cache_hit_pct === 'number' ? `${Math.round(p.cache_hit_pct)}% cache` : '—';
                head.add_child(label(`${(p.share_pct ?? 0).toFixed(1)}% · ${fmtTokens(p.total_tokens ?? 0)} · ${pHit} · ${pCost}`, 'esp-tiny esp-muted esp-tnum'));
                row.add_child(head);
                const track = new St.Widget({style_class: 'esp-bar-track', style: `width: ${USAGE_INNER_W}px;`, x_align: START});
                const fw = Math.max(p.total_tokens > 0 ? 4 : 0, Math.round((USAGE_INNER_W * (p.total_tokens ?? 0)) / maxP));
                if (fw > 0)
                    track.add_child(new St.Widget({style_class: 'esp-bar-fill esp-bar-fill-provider', style: `width: ${fw}px;`}));
                row.add_child(track);
                pCard.add_child(row);
            }
            body.add_child(pCard);
        }

        // 10. Top Models
        if ((ov.models ?? []).length) {
            const mCard = vbox({style_class: 'esp-usage-section'});
            mCard.add_child(label('TOP MODELS', 'esp-caption esp-muted'));
            const maxM = Math.max(1, ...ov.models.map(m => m.total_tokens ?? 0));
            const shown = this._usageShowAllModels ? ov.models : ov.models.slice(0, 6);
            for (const m of shown) {
                const row = vbox({style_class: 'esp-model-row'});
                const head = new St.BoxLayout({style_class: 'esp-model-head', y_align: CENTER});
                const nameLbl = label(m.key, 'esp-tiny esp-semi', {x_expand: true});
                nameLbl.clutter_text.ellipsize = Pango.EllipsizeMode.END;
                head.add_child(nameLbl);
                const mCost = fmtUsdEstimate(m.estimated_cost_usd) ?? 'unpriced';
                const mHit = typeof m.cache_hit_pct === 'number' ? `${Math.round(m.cache_hit_pct)}%` : '—';
                head.add_child(label(`${fmtTokens(m.total_tokens ?? 0)} · ${mHit} · ${mCost}`, 'esp-tiny esp-muted esp-tnum'));
                row.add_child(head);
                const track = new St.Widget({style_class: 'esp-bar-track', style: `width: ${USAGE_INNER_W}px;`, x_align: START});
                const fw = Math.max(m.total_tokens > 0 ? 4 : 0, Math.round((USAGE_INNER_W * (m.total_tokens ?? 0)) / maxM));
                if (fw > 0)
                    track.add_child(new St.Widget({style_class: 'esp-bar-fill esp-bar-fill-model', style: `width: ${fw}px;`}));
                row.add_child(track);
                mCard.add_child(row);
            }
            if (ov.models.length > 6) {
                const toggleBtn = new St.Button({
                    label: this._usageShowAllModels ? 'Show fewer' : `Show all ${ov.models.length} models`,
                    style_class: 'esp-small-btn esp-muted esp-tnum',
                    x_align: START,
                    can_focus: true,
                });
                toggleBtn.connect('clicked', () => {
                    this._usageShowAllModels = !this._usageShowAllModels;
                    this._renderMenu();
                });
                mCard.add_child(toggleBtn);
            }
            if ((ov.unpriced_models ?? []).length > 0) {
                const noteBin = new St.Bin({style_class: 'esp-unpriced-note', x_expand: true, x_align: Clutter.ActorAlign.FILL});
                noteBin.set_child(wrap(
                    'Internal models without public list prices are marked unpriced. Add optional overrides in ~/.config/espial/pricing.json.',
                    'esp-tiny esp-subtle',
                    USAGE_INNER_W - 20,
                    {x_align: START}
                ));
                mCard.add_child(noteBin);
            }
            body.add_child(mCard);
        }
    }

    _buildDailyActivityCard(ov, days) {
        const card = vbox({style_class: 'esp-usage-section'});
        const title = this._usagePeriod === 'today' ? 'LAST 7 DAYS' : this._usagePeriod === 'month' ? '30-DAY ACTIVITY' : 'DAILY ACTIVITY';
        const head = new St.BoxLayout({y_align: CENTER});
        head.add_child(label(title, 'esp-caption esp-muted', {x_expand: true}));
        const keyRow = new St.BoxLayout({style_class: 'esp-hist-legend', y_align: CENTER});
        for (const [dotCls, text] of [['esp-bar-fill-today', 'Today'], ['esp-bar-fill-peak', 'Peak']]) {
            const item = new St.BoxLayout({style_class: 'esp-hist-legend-item', y_align: CENTER});
            item.add_child(new St.Widget({style_class: `esp-hist-legend-dot ${dotCls}`, y_align: CENTER}));
            item.add_child(label(text, 'esp-tiny esp-subtle'));
            keyRow.add_child(item);
        }
        head.add_child(keyRow);
        card.add_child(head);

        const maxDay = Math.max(1, ...days.map(d => d.total_tokens ?? 0));
        const peakDate = ov.stats?.peak_day?.date ?? null;

        if (this._usagePeriod === 'month' && days.length > 10) {
            const histRow = new St.BoxLayout({style_class: 'esp-hist-wrap', y_align: END});
            const chartSlice = days.slice(-30);
            for (const d of chartSlice) {
                const val = d.total_tokens ?? 0;
                const isToday = d.key === ov.until;
                const isPeak = peakDate === d.key && val > 0;
                const col = vbox({
                    style_class: 'esp-hist-col',
                    style: 'height: 60px;',
                    y_align: END,
                });
                col.add_child(new St.Widget({y_expand: true}));
                if (val <= 0) {
                    col.add_child(new St.Widget({
                        style_class: 'esp-hist-bar-zero',
                        x_align: CENTER,
                    }));
                } else {
                    const h = Math.max(4, Math.round((val / maxDay) * 58));
                    const fillCls = isToday ? 'esp-bar-fill-today' : isPeak ? 'esp-bar-fill-peak' : 'esp-bar-fill';
                    col.add_child(new St.Widget({
                        style_class: `esp-hist-bar ${fillCls}`,
                        style: `height: ${h}px;`,
                        x_align: CENTER,
                    }));
                }
                histRow.add_child(col);
            }
            card.add_child(histRow);

            const axis = new St.BoxLayout({style_class: 'esp-hist-axis'});
            axis.add_child(label(fmtShortDate(chartSlice[0].key, ov.until), 'esp-tiny esp-subtle esp-tnum', {x_expand: true, x_align: START}));
            axis.add_child(label(fmtShortDate(chartSlice[Math.floor(chartSlice.length / 2)].key, ov.until), 'esp-tiny esp-subtle esp-tnum', {x_expand: true, x_align: CENTER}));
            axis.add_child(label(fmtShortDate(chartSlice[chartSlice.length - 1].key, ov.until), 'esp-tiny esp-subtle esp-tnum', {x_expand: true, x_align: END}));
            card.add_child(axis);

            const activeDays = [...days].reverse().filter(d => (d.total_tokens ?? 0) > 0);
            const shownDays = this._usageShowAllDays ? activeDays : activeDays.slice(0, 6);
            this._addDailyRows(card, shownDays, maxDay, ov.until, peakDate);
            if (activeDays.length > 6) {
                const moreBtn = new St.Button({
                    label: this._usageShowAllDays ? 'Show fewer days' : `Show all ${activeDays.length} active days`,
                    style_class: 'esp-small-btn esp-muted esp-tnum',
                    x_align: START,
                    can_focus: true,
                });
                moreBtn.connect('clicked', () => {
                    this._usageShowAllDays = !this._usageShowAllDays;
                    this._renderMenu();
                });
                card.add_child(moreBtn);
            }
        } else {
            this._addDailyRows(card, days, maxDay, ov.until, peakDate);
        }
        return card;
    }

    _addDailyRows(card, rows, maxDay, todayYmd, peakDate) {
        const barW = 194;
        for (const d of rows) {
            const val = d.total_tokens ?? 0;
            const isToday = d.key === todayYmd;
            const isPeak = peakDate === d.key && val > 0;
            const row = new St.BoxLayout({style_class: 'esp-bar-row', y_align: CENTER});
            row.add_child(label(
                fmtShortDate(d.key, todayYmd),
                isToday ? 'esp-tiny esp-semi esp-tnum' : 'esp-tiny esp-muted esp-tnum',
                {style: 'width: 48px;'}
            ));
            const track = new St.Widget({style_class: 'esp-bar-track', style: `width: ${barW}px;`, y_align: CENTER});
            if (val > 0) {
                const fw = Math.max(4, Math.round((val / maxDay) * barW));
                const fillCls = isToday ? 'esp-bar-fill-today' : isPeak ? 'esp-bar-fill-peak' : 'esp-bar-fill';
                track.add_child(new St.Widget({style_class: `esp-bar-fill ${fillCls}`, style: `width: ${fw}px;`}));
            }
            row.add_child(track);
            const rightCell = (text, cls, width) => {
                const cell = new St.BoxLayout({style: `width: ${width}px;`, y_align: CENTER});
                cell.add_child(new St.Widget({x_expand: true}));
                cell.add_child(label(text, cls));
                return cell;
            };
            row.add_child(rightCell(fmtTokens(val), 'esp-tiny esp-semi esp-tnum', 56));
            const hit = typeof d.cache_hit_pct === 'number' ? `${Math.round(d.cache_hit_pct)}%` : '—';
            row.add_child(rightCell(hit, 'esp-tiny esp-subtle esp-tnum', 38));
            const cost = fmtUsdEstimate(d.estimated_cost_usd) ?? (val > 0 ? 'unpriced' : '—');
            row.add_child(rightCell(cost, 'esp-tiny esp-muted esp-tnum', 76));
            card.add_child(row);
        }
    }

    /** Switch suggestion banner: only when a multi-account service has a clearly roomier or more urgent option. */
    _addAdviceBanner(body, accounts, services, now) {
        const recs = switchRecommendations(accounts, services, now);
        if (!recs.length)
            return;
        const card = vbox({style_class: 'esp-banner esp-banner-advice'});
        card.add_child(label('RECOMMENDED SWITCH', 'esp-caption esp-warn-text'));
        recs.forEach((rec, idx) => {
            if (idx > 0)
                card.add_child(new St.Widget({style_class: 'esp-divider'}));
            const block = vbox({style: 'spacing: 3px;'});
            const topRow = new St.BoxLayout({style_class: 'esp-banner-row', y_align: CENTER});
            const titleLbl = label(`Switch to ${rec.best.label}`, 'esp-small esp-semi', {x_expand: true});
            titleLbl.clutter_text.ellipsize = Pango.EllipsizeMode.END;
            topRow.add_child(titleLbl);
            topRow.add_child(label(panelNumbers(rec.best), 'esp-num esp-ok-text'));
            if (rec.offlineInfo)
                topRow.add_child(label(rec.offlineInfo.badge, 'esp-badge esp-badge-muted'));
            block.add_child(topRow);

            if (rec.offlineInfo) {
                const ageText = rec.offlineInfo.ageSecs !== null ? fmtAgo(rec.offlineInfo.ageSecs) : null;
                let sub;
                if (rec.offlineInfo.allRefilled)
                    sub = ageText ? `Est. refilled since last check ${ageText}` : 'Est. refilled (cached snapshot)';
                else if (rec.offlineInfo.partialRefilled)
                    sub = `${rec.offlineInfo.switchSummary} · other limits cached ${ageText ?? ''}`.trim();
                else
                    sub = ageText ? `Estimated from last check ${ageText}` : 'Estimated from cached snapshot';
                block.add_child(wrap(sub, 'esp-tiny esp-muted esp-tnum', TEXT_W - 24));
            }

            if (rec.urgency?.kind === 'depleting') {
                const resetPart = rec.urgency.secsUntilReset > 0 ? ` (resets in ${fmtDur(rec.urgency.secsUntilReset)})` : '';
                block.add_child(wrap(
                    `${rec.current.label}: ${rec.urgency.shortWindow} hits 0% ${fmtWhen(rec.urgency.emptyAt, now)}${resetPart}`,
                    'esp-tiny esp-warn-text esp-tnum',
                    TEXT_W - 24
                ));
            } else if (rec.urgency?.kind === 'empty') {
                const untilPart = rec.urgency.resetsAt ? ` until ${fmtClock(rec.urgency.resetsAt)}` : '';
                block.add_child(wrap(
                    `${rec.current.label}: ${rec.urgency.shortWindow} empty${untilPart}`,
                    'esp-tiny esp-low-text esp-tnum',
                    TEXT_W - 24
                ));
            }
            card.add_child(block);
        });
        body.add_child(card);
    }

    _addResetsBanner(body, accounts, now) {
        const list = [];
        for (const acc of accounts) {
            for (const r of resets(acc))
                list.push({acc, r});
        }
        if (!list.length)
            return;
        list.sort((a, b) => (a.r.expires_at ?? Infinity) - (b.r.expires_at ?? Infinity));
        const card = vbox({style_class: 'esp-banner esp-banner-resets'});
        card.add_child(label('FREE RESETS', 'esp-caption esp-accent-text'));
        for (const {acc, r} of list) {
            const row = new St.BoxLayout({style_class: 'esp-banner-row', y_align: CENTER});
            const count = r.count > 1 ? `${r.count}× ` : '';
            row.add_child(label(`↺ ${acc.label}: ${count}${r.label}`, 'esp-small esp-semi', {x_expand: true}));
            if (r.expires_at) {
                const delta = r.expires_at - now;
                const soon = delta < 24 * 3600;
                row.add_child(label(fmtIn(delta), soon ? 'esp-small esp-warn-text esp-tnum' : 'esp-small esp-muted esp-tnum'));
            }
            card.add_child(row);
            if (r.note || r.usable === false) {
                const why = [r.usable === false ? 'Not usable yet' : null, r.note].filter(Boolean).join(' · ');
                card.add_child(wrap(why, 'esp-tiny esp-muted', TEXT_W - 24));
            }
        }
        body.add_child(card);
    }

    _buildProviderCard(service, mine, now, services) {
        const card = vbox({style_class: 'esp-provider-card'});

        const pHead = new St.BoxLayout({style_class: 'esp-provider-head', y_align: CENTER});
        pHead.add_child(label(service.title.toUpperCase(), 'esp-caption esp-muted', {x_expand: true}));
        if (mine.length > 1)
            pHead.add_child(label(`${mine.length} accounts`, 'esp-badge'));
        card.add_child(pHead);

        mine.forEach((acc, idx) => {
            if (idx > 0)
                card.add_child(new St.Widget({style_class: 'esp-divider'}));
            card.add_child(this._buildAccountBlock(acc, now, services));
        });

        return card;
    }

    _statusDot(acc) {
        const wrapBox = new St.Bin({style_class: 'esp-dot-wrap', y_align: CENTER});
        if (acc.error && (needsSignIn(acc) || !hasCachedQuota(acc))) {
            wrapBox.set_child(warnIcon(13, 'esp-low-text'));
            return wrapBox;
        }
        let cls = 'esp-dot-ok';
        if (acc.offline)
            cls = 'esp-dot-offline';
        else if (acc.blocked || (hasHeadroom(acc) && acc.headroom < 15) || (!hasHeadroom(acc) && hasBalance(acc) && acc.balance.remaining <= 0))
            cls = 'esp-dot-low';
        else if (acc.in_app)
            cls = 'esp-dot-app';
        else if (hasHeadroom(acc) && acc.headroom < 40)
            cls = 'esp-dot-warn';
        wrapBox.set_child(new St.Widget({style_class: `esp-dot ${cls}`}));
        return wrapBox;
    }

    _buildAccountBlock(acc, now, services) {
        const wrapBox = vbox({style_class: 'esp-account-wrap'});
        const open = this._expanded.has(acc.id);

        const btn = new St.Button({
            style_class: 'esp-account',
            accessible_name: `${acc.label} quota details`,
            can_focus: true,
            x_expand: true,
        });
        const col = vbox({x_expand: true, style_class: 'esp-account-col'});

        const top = new St.BoxLayout({style_class: 'esp-row-top', y_align: CENTER});
        top.add_child(this._statusDot(acc));

        const nameLbl = label(acc.label, 'esp-semi', {x_expand: true});
        nameLbl.clutter_text.ellipsize = Pango.EllipsizeMode.END;
        top.add_child(nameLbl);

        const chips = new St.BoxLayout({style_class: 'esp-chips', y_align: CENTER});
        if (acc.in_app)
            chips.add_child(label('Active', 'esp-badge esp-badge-accent'));
        else if (acc.offline && acc.updated_at)
            chips.add_child(label(`Cached ${fmtAgoCompact(now - acc.updated_at)}`, 'esp-badge esp-badge-muted'));
        else if (acc.offline)
            chips.add_child(label('Cached', 'esp-badge esp-badge-muted'));
        if (acc.plan)
            chips.add_child(label(acc.plan, 'esp-badge'));
        const resetCount = usableResets(acc).reduce((m, r) => m + (r.count ?? 1), 0);
        if (resetCount > 0)
            chips.add_child(label(`↺${resetCount}`, 'esp-badge esp-badge-perk'));
        top.add_child(chips);

        const chevron = new St.Icon({
            icon_name: open ? 'pan-down-symbolic' : 'pan-end-symbolic',
            icon_size: 13,
            y_align: CENTER,
            style_class: 'esp-subtle',
        });
        top.add_child(chevron);
        col.add_child(top);

        const groups = pools(acc);
        const multi = groups.length > 1 || (groups[0] ?? null) !== null;
        const hasMainWindows = (acc.windows ?? []).some(isMain);
        if (hasMainWindows) {
            for (const g of groups) {
                if (multi)
                    col.add_child(label(g ?? 'Main', 'esp-pool-label esp-muted'));
                col.add_child(this._buildDualMeters(acc, g, now));
            }
        } else if (acc.windows?.length) {
            for (const w of acc.windows) {
                const meter = vbox({
                    style_class: 'esp-meter esp-meter-single',
                    style: 'width: 436px;',
                });
                const head = new St.BoxLayout({style_class: 'esp-meter-head', y_align: CENTER});
                head.add_child(label(w.name.toUpperCase(), 'esp-tiny esp-muted'));
                head.add_child(label(pct(w.left_pct), `esp-num esp-${level(w.left_pct)}-text`));
                head.add_child(new St.Widget({x_expand: true}));
                const rightText = w.detail || (hasBalance(acc) ? fmtBalance(acc.balance) : (w.resets_at ? fmtDur(w.resets_at - now) : ''));
                if (rightText)
                    head.add_child(label(rightText, 'esp-tiny esp-subtle esp-tnum'));
                meter.add_child(head);
                meter.add_child(progressBar(414, 6, w.left_pct, evenPace(w, now), this._settings.get_boolean('show-pace-ticks')));
                col.add_child(meter);
            }
        } else if (hasBalance(acc)) {
            const balRow = new St.BoxLayout({style_class: 'esp-meter-head esp-meter-single', y_align: CENTER});
            balRow.add_child(label('BALANCE', 'esp-tiny esp-muted'));
            balRow.add_child(label(fmtBalance(acc.balance), `esp-num esp-${balanceLevel(acc)}-text esp-tnum`));
            col.add_child(balRow);
        }

        if (acc.in_app && !acc.offline && !acc.error) {
            const urgency = activeUrgency(acc, now);
            if (urgency?.kind === 'depleting') {
                const resetPart = urgency.secsUntilReset > 0 ? ` · resets in ${fmtDur(urgency.secsUntilReset)}` : '';
                col.add_child(wrap(
                    `${urgency.windowName} pace: hits 0% ${fmtWhen(urgency.emptyAt, now)}${resetPart}`,
                    'esp-tiny esp-warn-text esp-tnum',
                    TEXT_W - 52,
                    {style: 'padding-left: 22px;'}
                ));
            }
        }

        btn.set_child(col);
        wrapBox.add_child(btn);

        if (acc.error) {
            const errBox = vbox({style_class: 'esp-banner esp-banner-error'});
            const errRow = new St.BoxLayout({style_class: 'esp-banner-row', y_align: CENTER});
            errRow.add_child(warnIcon(13, 'esp-low-text'));
            errRow.add_child(wrap(plainError(acc.error), 'esp-small esp-low-text', TEXT_W - 60));
            errBox.add_child(errRow);
            if (needsSignIn(acc)) {
                const signBtn = new St.Button({
                    label: 'Sign in again',
                    style_class: 'esp-pill-btn',
                    accessible_name: `Sign in again to ${acc.label}`,
                    x_align: START,
                    can_focus: true,
                });
                signBtn.connect('clicked', () => this._openTerminal(['login', acc.id]));
                errBox.add_child(signBtn);
            }
            wrapBox.add_child(errBox);
        }

        const details = this._buildDetails(acc, now, services);
        details.visible = open;
        wrapBox.add_child(details);

        const toggle = () => {
            const show = !details.visible;
            details.visible = show;
            chevron.icon_name = show ? 'pan-down-symbolic' : 'pan-end-symbolic';
            if (show)
                this._expanded.add(acc.id);
            else
                this._expanded.delete(acc.id);
        };
        btn.connect('clicked', toggle);
        btn.activate = toggle;

        return wrapBox;
    }

    _buildDualMeters(acc, group, now) {
        const row = new St.BoxLayout({style_class: 'esp-meters'});
        const w5 = windowOf(acc, group, '5h');
        const ww = windowOf(acc, group, 'week');
        const showTicks = this._settings.get_boolean('show-pace-ticks');
        const hasErr = Boolean(acc.error);

        for (const [title, w] of [['5-hour', w5], ['Weekly', ww]]) {
            const meter = vbox({
                style_class: 'esp-meter',
                style: `width: ${METER_W}px;`,
            });
            const head = new St.BoxLayout({style_class: 'esp-meter-head', y_align: CENTER});
            head.add_child(label(title, 'esp-tiny esp-muted'));

            if (w) {
                const cls = `esp-${level(w.left_pct)}-text`;
                head.add_child(label(pct(w.left_pct), `esp-num ${cls}`));
                head.add_child(new St.Widget({x_expand: true}));

                let rightText = 'Full';
                if (w.detail && w.detail.includes('paused'))
                    rightText = 'Paused';
                else if (w.resets_at && !(hasErr && w.resets_at <= now))
                    rightText = w.resets_at <= now ? 'Resetting' : fmtDur(w.resets_at - now);
                else if (w.left_pct < 100)
                    rightText = '—';

                head.add_child(label(rightText, 'esp-tiny esp-subtle esp-tnum'));
                meter.add_child(head);
                meter.add_child(progressBar(METER_W, 6, w.left_pct, evenPace(w, now), showTicks));
            } else {
                head.add_child(label('—', 'esp-tiny esp-subtle'));
                meter.add_child(head);
                meter.add_child(progressBar(METER_W, 6, 0, null, false));
            }
            row.add_child(meter);
        }
        return row;
    }

    _buildDetails(acc, now, services) {
        const box = vbox({style_class: 'esp-details'});
        const hasErr = Boolean(acc.error);
        const svcTitle = services.find(s => s.id === acc.provider)?.title ?? 'App';
        const offlineInfo = offlineEstimateInfo(acc, now, svcTitle);

        if (offlineInfo) {
            const note = new St.Bin({style_class: 'esp-offline-note', x_expand: true});
            note.set_child(wrap(offlineInfo.drawerExplanation, 'esp-tiny esp-muted esp-tnum', 384));
            box.add_child(note);
        }

        if (acc.offline && !acc.updated_at) {
            // Explanation already shown above.
        } else {
            const mainWindows = (acc.windows ?? []).filter(isMain);
            let lastGroup = Symbol('init');
            const showGroupHeader = mainWindows.some(w => Boolean(w.group));
            for (const w of mainWindows) {
                if (showGroupHeader && w.group !== lastGroup) {
                    lastGroup = w.group;
                    box.add_child(label((w.group ?? 'Main').toUpperCase(), 'esp-caption esp-muted'));
                }
                const row = new St.BoxLayout({style_class: 'esp-fact', y_align: CENTER});
                const title = w.name === '5h' ? '5-HOUR' : 'WEEKLY';
                row.add_child(label(title, 'esp-caption esp-subtle', {style: 'width: 58px;'}));

                let when = 'No reset time';
                if (w.left_pct >= 100)
                    when = 'Full';
                else if (w.resets_at && !(hasErr && w.resets_at <= now))
                    when = `Resets ${fmtClock(w.resets_at)}`;
                row.add_child(label(when, 'esp-tiny esp-muted esp-tnum', {style: 'width: 112px;'}));

                const f = forecast(w, now);
                if (w.detail)
                    row.add_child(wrap(w.detail, 'esp-tiny esp-muted esp-tnum', 218, {x_expand: true}));
                else if (f && !acc.offline && !hasErr)
                    row.add_child(wrap(f.text, `esp-tiny ${f.cls} esp-tnum`, 218, {x_expand: true}));
                box.add_child(row);
            }

            for (const w of (acc.windows ?? []).filter(w => !isMain(w))) {
                const row = new St.BoxLayout({style_class: 'esp-fact', y_align: CENTER});
                row.add_child(label(w.name.toUpperCase(), 'esp-caption esp-subtle', {style: `width: ${FACT_LABEL_W}px;`}));
                row.add_child(progressBar(78, 5, w.left_pct, null, false));
                row.add_child(label(pct(w.left_pct), `esp-tiny esp-semi esp-tnum esp-${level(w.left_pct)}-text`));
                const info = [
                    w.detail,
                    w.resets_at && !(hasErr && w.resets_at <= now) ? fmtIn(w.resets_at - now) : null,
                ].filter(Boolean).join(' · ');
                if (info)
                    row.add_child(wrap(info, 'esp-tiny esp-muted esp-tnum', TEXT_W - FACT_LABEL_W - 180, {x_expand: true}));
                box.add_child(row);
            }

            if (hasBalance(acc)) {
                const balRow = new St.BoxLayout({style_class: 'esp-fact', y_align: CENTER});
                balRow.add_child(label('BALANCE', 'esp-caption esp-accent-text', {style: `width: ${FACT_LABEL_W}px;`}));
                balRow.add_child(label(fmtBalance(acc.balance), `esp-tiny esp-semi esp-tnum esp-${balanceLevel(acc)}-text`));
                box.add_child(balRow);
            }

            const balText = hasBalance(acc) ? fmtBalance(acc.balance) : null;
            for (const p of acc.perks ?? []) {
                if (balText && p.kind === 'credits' && p.label === balText && !p.note && !p.expires_at)
                    continue;
                const row = new St.BoxLayout({style_class: 'esp-fact', y_align: CENTER});
                row.add_child(label(p.kind === 'reset' ? 'RESET' : 'CREDITS', 'esp-caption esp-accent-text', {style: `width: ${FACT_LABEL_W}px;`}));
                const count = p.count > 1 ? `${p.count}× ` : '';
                const bits = [`${count}${p.label}`];
                if (p.expires_at)
                    bits.push(`expires ${fmtClock(p.expires_at)}`);
                if (p.usable === false)
                    bits.push('not usable yet');
                row.add_child(wrap(bits.join(' · '), 'esp-tiny esp-muted esp-tnum', TEXT_W - FACT_LABEL_W - 70, {x_expand: true}));
                box.add_child(row);
                if (p.note) {
                    const noteRow = new St.BoxLayout({style_class: 'esp-fact'});
                    noteRow.add_child(new St.Widget({style: `width: ${FACT_LABEL_W}px;`}));
                    noteRow.add_child(wrap(p.note, 'esp-tiny esp-subtle esp-tnum', TEXT_W - FACT_LABEL_W - 70));
                    box.add_child(noteRow);
                }
            }
        }

        const foot = new St.BoxLayout({style_class: 'esp-details-footer', y_align: CENTER});
        const source = accountSourceLabel(acc, services);
        const fresh = acc.updated_at
            ? (acc.offline ? `checked ${fmtAgo(now - acc.updated_at)}` : `updated ${fmtAgo(now - acc.updated_at)}`)
            : null;
        const meta = [acc.plan, source, fresh].filter(Boolean).join(' · ');
        foot.add_child(label(meta, 'esp-tiny esp-subtle esp-tnum', {x_expand: true}));

        const hideContent = new St.BoxLayout({style_class: 'esp-btn-inner', y_align: CENTER});
        hideContent.add_child(new St.Icon({icon_name: 'view-conceal-symbolic', icon_size: 12, y_align: CENTER}));
        hideContent.add_child(label('Hide', 'esp-tiny esp-semi'));
        const hideBtn = new St.Button({
            child: hideContent,
            style_class: 'esp-small-btn',
            accessible_name: `Hide ${acc.label}`,
            can_focus: true,
            y_align: CENTER,
        });
        hideBtn.connect('clicked', () => this._setAccountHidden(acc, true));
        foot.add_child(hideBtn);

        box.add_child(foot);
        return box;
    }

    // ---------------------------------------------------- inline quick settings view

    _renderSettingsBody(body, all) {
        const accCard = vbox({style_class: 'esp-settings-card'});
        accCard.add_child(label('ACCOUNTS VISIBILITY', 'esp-caption esp-muted'));
        accCard.add_child(wrap('Hidden accounts are omitted from the top bar, menu, alerts, and background polling.', 'esp-tiny esp-subtle', TEXT_W - 28));

        if (!all.length) {
            accCard.add_child(label('No accounts configured yet.', 'esp-small esp-muted'));
        } else {
            for (const s of resolveServices(this._data)) {
                const mine = all.filter(a => a.provider === s.id);
                if (!mine.length)
                    continue;
                accCard.add_child(label(s.title, 'esp-tiny esp-semi esp-muted', {style: 'padding-top: 4px;'}));
                for (const acc of mine) {
                    const row = new St.BoxLayout({style_class: 'esp-settings-row', y_align: CENTER});
                    const info = vbox({x_expand: true});
                    info.add_child(label(acc.label, 'esp-small esp-semi'));
                    const sub = [acc.id, acc.plan].filter(Boolean).join(' · ');
                    info.add_child(label(sub, 'esp-tiny esp-subtle'));
                    row.add_child(info);
                    row.add_child(makeSwitch(
                        !acc.hidden,
                        `Show ${acc.label}`,
                        show => this._setAccountHidden(acc, !show)
                    ));
                    accCard.add_child(row);
                }
            }
        }
        body.add_child(accCard);

        const barCard = vbox({style_class: 'esp-settings-card'});
        barCard.add_child(label('TOP BAR', 'esp-caption esp-muted'));

        const curStyle = this._settings.get_string('panel-style');
        barCard.add_child(label('Display style', 'esp-tiny esp-subtle'));
        const styleSeg = new St.BoxLayout({style_class: 'esp-seg-group'});
        const styleBtns = [];
        for (const [id, text] of [['both', '5h / Wk'], ['min', 'Min %'], ['dots', 'Dots'], ['icon', 'Icon']]) {
            const b = new St.Button({
                label: text,
                style_class: curStyle === id ? 'esp-seg-btn esp-seg-btn-active' : 'esp-seg-btn esp-muted',
                accessible_name: `Top bar display style: ${text}`,
                x_expand: true,
                can_focus: true,
            });
            styleBtns.push([id, b]);
            b.connect('clicked', () => {
                for (const [otherId, otherBtn] of styleBtns) {
                    otherBtn.style_class = otherId === id
                        ? 'esp-seg-btn esp-seg-btn-active'
                        : 'esp-seg-btn esp-muted';
                }
                this._settings.set_string('panel-style', id);
            });
            styleSeg.add_child(b);
        }
        barCard.add_child(styleSeg);

        const curPos = this._settings.get_string('panel-position');
        barCard.add_child(label('Panel position', 'esp-tiny esp-subtle', {style: 'padding-top: 2px;'}));
        const posSeg = new St.BoxLayout({style_class: 'esp-seg-group'});
        for (const [id, text] of [['left', 'Left'], ['center', 'Center'], ['right', 'Right']]) {
            const b = new St.Button({
                label: text,
                style_class: curPos === id ? 'esp-seg-btn esp-seg-btn-active' : 'esp-seg-btn esp-muted',
                accessible_name: `Panel position: ${text}`,
                x_expand: true,
                can_focus: true,
            });
            b.connect('clicked', () => this._settings.set_string('panel-position', id));
            posSeg.add_child(b);
        }
        barCard.add_child(posSeg);
        body.add_child(barCard);

        const optCard = vbox({style_class: 'esp-settings-card'});
        optCard.add_child(label('OPTIONS', 'esp-caption esp-muted'));

        const toggles = [
            ['show-pace-ticks', 'Even-pace markers on bars'],
            ['show-panel-resets', 'Free resets badge in top bar'],
            ['show-panel-tokens', "Today's tokens in top bar"],
            ['notifications-enabled', 'Desktop notifications'],
            ['notify-budget', 'Daily usage budget alerts'],
        ];
        for (const [key, text] of toggles) {
            const row = new St.BoxLayout({style_class: 'esp-settings-row', y_align: CENTER});
            row.add_child(label(text, 'esp-small', {x_expand: true}));
            row.add_child(makeSwitch(this._settings.get_boolean(key), text, val => {
                this._settings.set_boolean(key, val);
            }));
            optCard.add_child(row);
        }
        body.add_child(optCard);

        const budgetCard = vbox({style_class: 'esp-settings-card'});
        budgetCard.add_child(label('DAILY BUDGETS (OPTIONAL)', 'esp-caption esp-muted'));
        const curTokBudget = this._data?.config?.daily_token_budget ?? null;
        const curCostBudget = this._data?.config?.daily_cost_budget_usd ?? null;

        budgetCard.add_child(label(
            curTokBudget ? `Token limit (current: ${fmtTokens(curTokBudget)})` : 'Token limit (off)',
            'esp-tiny esp-subtle esp-tnum'
        ));
        const tokSeg = new St.BoxLayout({style_class: 'esp-seg-group'});
        for (const [val, text] of [[null, 'Off'], [100_000_000, '100M'], [250_000_000, '250M'], [500_000_000, '500M']]) {
            const active = curTokBudget === val;
            const b = new St.Button({
                label: text,
                style_class: active ? 'esp-seg-btn esp-seg-btn-active' : 'esp-seg-btn esp-muted',
                accessible_name: `Daily token budget: ${text}`,
                x_expand: true,
                can_focus: true,
            });
            b.connect('clicked', () => this._setBudget('token', val ? text : 'off', val));
            tokSeg.add_child(b);
        }
        budgetCard.add_child(tokSeg);

        budgetCard.add_child(label(
            curCostBudget ? `API est. cost limit (current: $${curCostBudget.toFixed(2)})` : 'API est. cost limit (off)',
            'esp-tiny esp-subtle esp-tnum',
            {style: 'padding-top: 2px;'}
        ));
        const costSeg = new St.BoxLayout({style_class: 'esp-seg-group'});
        for (const [val, text] of [[null, 'Off'], [10, '$10'], [25, '$25'], [50, '$50']]) {
            const active = curCostBudget !== null && val !== null && Math.abs(curCostBudget - val) < 0.005 || (curCostBudget === null && val === null);
            const b = new St.Button({
                label: text,
                style_class: active ? 'esp-seg-btn esp-seg-btn-active' : 'esp-seg-btn esp-muted',
                accessible_name: `Daily API cost budget: ${text}`,
                x_expand: true,
                can_focus: true,
            });
            b.connect('clicked', () => this._setBudget('cost', val ? String(val) : 'off', val));
            costSeg.add_child(b);
        }
        budgetCard.add_child(costSeg);
        body.add_child(budgetCard);
    }

    _setBudget(kind, cliArg, nextVal) {
        const sub = kind === 'token' ? 'set-token-budget' : 'set-cost-budget';
        const field = kind === 'token' ? 'daily_token_budget' : 'daily_cost_budget_usd';
        const prevVal = this._data?.config?.[field] ?? null;
        if (this._data?.config)
            this._data.config[field] = nextVal;
        if (this.menu.isOpen)
            this._renderMenu();
        this._run(['config', sub, cliArg], (ok, _out, err) => {
            if (!ok) {
                if (this._data?.config)
                    this._data.config[field] = prevVal;
                if (this.menu.isOpen)
                    this._renderMenu();
                Main.notify('Espial', `Couldn't update daily budget: ${(err || 'command failed').trim()}`);
            }
            this._usageCache.clear();
            this.refresh(false);
        });
    }

    _setAccountHidden(acc, hidden) {
        const prevHidden = acc.hidden;
        acc.hidden = hidden;
        if (this._data)
            this._data.hidden_count = this._allAccounts().filter(a => a.hidden).length;
        this._renderPanel();
        if (this.menu.isOpen && this._view !== 'settings')
            this._renderMenu();

        this._run([hidden ? 'hide' : 'show', '--', acc.id], (ok, _out, err) => {
            if (!ok) {
                acc.hidden = prevHidden;
                if (this._data)
                    this._data.hidden_count = this._allAccounts().filter(a => a.hidden).length;
                this._render();
                Main.notify('Espial', `Couldn't update ${acc.label}: ${(err || 'command failed').trim()}`);
                return;
            }
            if (!hidden) {
                this._run(['--live', '--only', acc.id, '--json', '--all'], () => {
                    this.refresh(false);
                });
            }
        });
    }

    destroy() {
        this._cancellable.cancel();
        for (const p of this._procs) {
            try {
                p.force_exit();
            } catch {
                // ignore
            }
        }
        this._procs.clear();
        this._stopUiTick();
        if (this._resetTimer) {
            GLib.source_remove(this._resetTimer);
            this._resetTimer = 0;
        }
        if (this._monitorDebounceId) {
            GLib.source_remove(this._monitorDebounceId);
            this._monitorDebounceId = 0;
        }
        if (this._scrollIdleId) {
            GLib.source_remove(this._scrollIdleId);
            this._scrollIdleId = 0;
        }
        if (this._copiedTimer) {
            GLib.source_remove(this._copiedTimer);
            this._copiedTimer = 0;
        }
        this._usageCache.clear();
        for (const {mon, sig} of this._monitors) {
            mon.disconnect(sig);
            mon.cancel();
        }
        this._monitors = [];
        if (this._openStateSig) {
            this.menu.disconnect(this._openStateSig);
            this._openStateSig = 0;
        }
        if (this._ifaceSig) {
            this._ifaceSettings.disconnect(this._ifaceSig);
            this._ifaceSig = 0;
        }
        if (this._themeCtxSig) {
            this._themeCtx?.disconnect(this._themeCtxSig);
            this._themeCtxSig = 0;
        }
        this._themeCtx = null;
        if (this._settingsSig) {
            this._settings.disconnect(this._settingsSig);
            this._settingsSig = 0;
        }
        this._ifaceSettings = null;
        this._settings = null;
        this._ext = null;
        this._data = null;
        this._inner = null;
        this._scroll = null;
        super.destroy();
    }
});

export default class EspialExtension extends Extension {
    enable() {
        this._settings = this.getSettings();
        this._posSig = this._settings.connect('changed::panel-position', () => {
            this._reposition();
        });
        this._addIndicator();
    }

    _addIndicator() {
        const pos = this._settings.get_string('panel-position');
        const box = ['left', 'center', 'right'].includes(pos) ? pos : 'center';
        const index = box === 'center' ? 0 : box === 'right' ? 0 : -1;
        this._indicator = new QuotaIndicator(this, this._settings);
        Main.panel.addToStatusArea(this.uuid, this._indicator, index, box);
    }

    _reposition() {
        this._indicator?.destroy();
        this._indicator = null;
        this._addIndicator();
    }

    disable() {
        if (this._posSig) {
            this._settings?.disconnect(this._posSig);
            this._posSig = 0;
        }
        this._indicator?.destroy();
        this._indicator = null;
        this._settings = null;
    }
}
