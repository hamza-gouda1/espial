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
    evenPace,
    fmtAgo,
    fmtAgoCompact,
    fmtBalance,
    fmtDur,
    forecastStatus,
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
    resets,
    resolveServices,
    selectBestAccount,
    switchRecommendations,
    usableResets,
    usageTodaySummary,
    windowOf,
} from './logic.js';

const UI_TICK_SECS = 60;
const SUBPROC_TIMEOUT_SECS = 35;
const INSTALL_DOCS_URL = 'https://github.com/hamza-gouda1/espial#installation';

const CENTER = Clutter.ActorAlign.CENTER;
const END = Clutter.ActorAlign.END;
const START = Clutter.ActorAlign.START;
const METER_W = 192;
const TEXT_W = 428;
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
        this._view = 'quota'; // 'quota' | 'settings'
        this._lastRenderedView = 'quota';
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
        this._menuStyleSig = this.menu.box.connect('style-changed', () => this._syncTheme());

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
        try {
            const node = this.menu.box.get_theme_node();
            const bg = node.get_background_color();
            if (bg.alpha > 20) {
                const lum = (0.2126 * bg.red + 0.7152 * bg.green + 0.0722 * bg.blue) / 255;
                dark = lum < 0.5;
            }
        } catch {
            // fallback to color-scheme (default dark Shell unless prefer-light)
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
                head.add_child(label(status, 'esp-tiny esp-subtle'));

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
                style_class: 'esp-small-btn esp-muted',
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

    /** Compact single-line cached token summary ("Today: X.XM tok"). */
    _addUsageTodayStrip(body) {
        const summary = usageTodaySummary(this._data);
        if (!summary)
            return;
        const strip = new St.BoxLayout({style_class: 'esp-usage-strip', y_align: CENTER});
        strip.add_child(label(summary.label, 'esp-tiny esp-semi esp-muted', {x_expand: true}));
        if (summary.detail)
            strip.add_child(label(summary.detail, 'esp-tiny esp-subtle'));
        body.add_child(strip);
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
                block.add_child(wrap(sub, 'esp-tiny esp-muted', TEXT_W - 24));
            }

            if (rec.urgency?.kind === 'depleting') {
                const resetPart = rec.urgency.secsUntilReset ? ` (resets in ${fmtDur(rec.urgency.secsUntilReset)})` : '';
                block.add_child(wrap(
                    `${rec.current.label}: ${rec.urgency.shortWindow} hits 0% ${fmtWhen(rec.urgency.emptyAt, now)}${resetPart}`,
                    'esp-tiny esp-warn-text',
                    TEXT_W - 24
                ));
            } else if (rec.urgency?.kind === 'empty') {
                const untilPart = rec.urgency.resetsAt ? ` until ${fmtClock(rec.urgency.resetsAt)}` : '';
                block.add_child(wrap(
                    `${rec.current.label}: ${rec.urgency.shortWindow} empty${untilPart}`,
                    'esp-tiny esp-low-text',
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
                row.add_child(label(fmtIn(delta), soon ? 'esp-small esp-warn-text' : 'esp-small esp-muted'));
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
                    style_class: 'esp-meter',
                    style: `width: ${TEXT_W - 28}px;`,
                });
                const head = new St.BoxLayout({style_class: 'esp-meter-head', y_align: CENTER});
                head.add_child(label(w.name.toUpperCase(), 'esp-tiny esp-muted'));
                head.add_child(label(pct(w.left_pct), `esp-num esp-${level(w.left_pct)}-text`));
                head.add_child(new St.Widget({x_expand: true}));
                const rightText = w.detail || (hasBalance(acc) ? fmtBalance(acc.balance) : (w.resets_at ? fmtDur(w.resets_at - now) : ''));
                if (rightText)
                    head.add_child(label(rightText, 'esp-tiny esp-subtle'));
                meter.add_child(head);
                meter.add_child(progressBar(TEXT_W - 28, 6, w.left_pct, evenPace(w, now), this._settings.get_boolean('show-pace-ticks')));
                col.add_child(meter);
            }
        } else if (hasBalance(acc)) {
            const balRow = new St.BoxLayout({style_class: 'esp-meter-head', y_align: CENTER});
            balRow.add_child(label('BALANCE', 'esp-tiny esp-muted'));
            balRow.add_child(label(fmtBalance(acc.balance), `esp-num esp-${balanceLevel(acc)}-text`));
            col.add_child(balRow);
        }

        if (acc.in_app && !acc.offline && !acc.error) {
            const urgency = activeUrgency(acc, now);
            if (urgency?.kind === 'depleting') {
                const resetPart = urgency.secsUntilReset ? ` · resets in ${fmtDur(urgency.secsUntilReset)}` : '';
                col.add_child(wrap(
                    `${urgency.windowName} pace: hits 0% ${fmtWhen(urgency.emptyAt, now)}${resetPart}`,
                    'esp-tiny esp-warn-text',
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

                head.add_child(label(rightText, 'esp-tiny esp-subtle'));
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
            note.set_child(wrap(offlineInfo.drawerExplanation, 'esp-tiny esp-muted', TEXT_W - 84));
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
                row.add_child(label(title, 'esp-caption esp-subtle', {style: `width: ${FACT_LABEL_W}px;`}));

                let when = 'No reset time';
                if (w.left_pct >= 100)
                    when = 'Full';
                else if (w.resets_at && !(hasErr && w.resets_at <= now))
                    when = `Resets ${fmtClock(w.resets_at)}`;
                row.add_child(label(when, 'esp-tiny esp-muted', {style: 'width: 118px;'}));

                const f = forecast(w, now);
                if (w.detail)
                    row.add_child(wrap(w.detail, 'esp-tiny esp-muted', TEXT_W - FACT_LABEL_W - 202, {x_expand: true}));
                else if (f && !acc.offline && !hasErr)
                    row.add_child(wrap(f.text, `esp-tiny ${f.cls}`, TEXT_W - FACT_LABEL_W - 202, {x_expand: true}));
                box.add_child(row);
            }

            for (const w of (acc.windows ?? []).filter(w => !isMain(w))) {
                const row = new St.BoxLayout({style_class: 'esp-fact', y_align: CENTER});
                row.add_child(label(w.name.toUpperCase(), 'esp-caption esp-subtle', {style: `width: ${FACT_LABEL_W}px;`}));
                row.add_child(progressBar(78, 5, w.left_pct, null, false));
                row.add_child(label(pct(w.left_pct), `esp-tiny esp-semi esp-${level(w.left_pct)}-text`));
                const info = [
                    w.detail,
                    w.resets_at && !(hasErr && w.resets_at <= now) ? fmtIn(w.resets_at - now) : null,
                ].filter(Boolean).join(' · ');
                if (info)
                    row.add_child(wrap(info, 'esp-tiny esp-muted', TEXT_W - FACT_LABEL_W - 180, {x_expand: true}));
                box.add_child(row);
            }

            if (hasBalance(acc)) {
                const balRow = new St.BoxLayout({style_class: 'esp-fact', y_align: CENTER});
                balRow.add_child(label('BALANCE', 'esp-caption esp-accent-text', {style: `width: ${FACT_LABEL_W}px;`}));
                balRow.add_child(label(fmtBalance(acc.balance), `esp-tiny esp-semi esp-${balanceLevel(acc)}-text`));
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
                row.add_child(wrap(bits.join(' · '), 'esp-tiny esp-muted', TEXT_W - FACT_LABEL_W - 70, {x_expand: true}));
                box.add_child(row);
                if (p.note) {
                    const noteRow = new St.BoxLayout({style_class: 'esp-fact'});
                    noteRow.add_child(new St.Widget({style: `width: ${FACT_LABEL_W}px;`}));
                    noteRow.add_child(wrap(p.note, 'esp-tiny esp-subtle', TEXT_W - FACT_LABEL_W - 70));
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
        foot.add_child(label(meta, 'esp-tiny esp-subtle', {x_expand: true}));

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
            ['notifications-enabled', 'Desktop notifications'],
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
        if (this._menuStyleSig) {
            this.menu.box.disconnect(this._menuStyleSig);
            this._menuStyleSig = 0;
        }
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
