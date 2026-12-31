// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later

import Adw from 'gi://Adw';
import Gdk from 'gi://Gdk';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Gtk from 'gi://Gtk';

import {ExtensionPreferences} from 'resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js';
import {accountSourceLabel, fmtTokensCompact, parseBudgetInput, resolveServices} from './logic.js';

const PANEL_POSITIONS = [
    {id: 'center', label: 'Center (left of clock)'},
    {id: 'right', label: 'Right (system area)'},
    {id: 'left', label: 'Left (next to Activities)'},
];

const PANEL_STYLES = [
    {id: 'both', label: '5-hour & Weekly (%)'},
    {id: 'min', label: 'Lowest Remaining (%)'},
    {id: 'dots', label: 'Compact Status Dots'},
    {id: 'icon', label: 'Icon Only'},
];

const INTERVALS = [
    {secs: 120, label: '2 minutes'},
    {secs: 300, label: '5 minutes'},
    {secs: 600, label: '10 minutes'},
    {secs: 900, label: '15 minutes'},
];

const REPO_INSTALL_URL = 'https://github.com/hamza-gouda1/espial#installation';

const PREFS_FOCUS_CSS = `
.espial-prefs scrolledwindow:focus,
.espial-prefs scrolledwindow:focus-visible,
.espial-prefs list:focus,
.espial-prefs list:focus-visible {
  outline: none;
}

.espial-prefs button:focus:focus-visible,
.espial-prefs row:focus:focus-visible,
.espial-prefs switch:focus:focus-visible,
.espial-prefs checkbutton:focus:focus-visible,
.espial-prefs link:focus:focus-visible,
.espial-prefs menubutton > button:focus:focus-visible,
.espial-prefs dropdown > button:focus:focus-visible,
.espial-prefs entry:focus-within:focus-visible,
.espial-prefs spinbutton:focus-within:focus-visible {
  outline: 2px solid @accent_color;
  outline-offset: -2px;
}

.espial-prefs scale:focus:focus-visible > trough {
  outline: 2px solid @accent_color;
  outline-offset: 2px;
}
`;

function installFocusCss(window, disposables) {
    window.add_css_class('espial-prefs');
    const display = window.get_display?.() ?? Gdk.Display.get_default();
    if (!display)
        return;
    const provider = new Gtk.CssProvider();
    if (typeof provider.load_from_string === 'function')
        provider.load_from_string(PREFS_FOCUS_CSS);
    else
        provider.load_from_data(PREFS_FOCUS_CSS, -1);
    Gtk.StyleContext.add_provider_for_display(
        display,
        provider,
        Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
    );
    disposables.push(() => {
        Gtk.StyleContext.remove_provider_for_display(display, provider);
    });
}

function hardenFocusContainers(root) {
    if (!root)
        return;
    if (root instanceof Gtk.ScrolledWindow || root instanceof Gtk.ListBox)
        root.set_focusable(false);
    for (let child = root.get_first_child?.(); child; child = child.get_next_sibling?.())
        hardenFocusContainers(child);
}

function findBin() {
    return GLib.find_program_in_path('espial') ??
        GLib.build_filenamev([GLib.get_home_dir(), '.local', 'bin', 'espial']);
}

function isCancelled(err) {
    return Boolean(err?.matches?.(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED));
}

function runAsync(bin, args, cancellable, procs) {
    if (cancellable?.is_cancelled())
        return Promise.reject(new GLib.Error(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED, 'Cancelled'));
    return new Promise((resolve, reject) => {
        let proc;
        try {
            proc = Gio.Subprocess.new(
                [bin, ...args],
                Gio.SubprocessFlags.STDOUT_PIPE | Gio.SubprocessFlags.STDERR_PIPE
            );
        } catch (e) {
            reject(e);
            return;
        }
        procs?.add(proc);
        proc.communicate_utf8_async(null, cancellable, (p, res) => {
            procs?.delete(proc);
            try {
                const [, out, err] = p.communicate_utf8_finish(res);
                if (p.get_successful())
                    resolve(out ?? '');
                else
                    reject(new Error(err?.trim() || out?.trim() || `exit ${p.get_exit_status()}`));
            } catch (e) {
                reject(e);
            }
        });
    });
}

function querySystemdState(cancellable, procs) {
    if (cancellable?.is_cancelled())
        return Promise.reject(new GLib.Error(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED, 'Cancelled'));
    return new Promise((resolve, reject) => {
        let proc;
        try {
            proc = Gio.Subprocess.new(
                ['systemctl', '--user', 'is-active', 'espial.service'],
                Gio.SubprocessFlags.STDOUT_PIPE | Gio.SubprocessFlags.STDERR_PIPE
            );
        } catch (e) {
            reject(e);
            return;
        }
        procs?.add(proc);
        proc.communicate_utf8_async(null, cancellable, (p, res) => {
            procs?.delete(proc);
            try {
                const [, out, err] = p.communicate_utf8_finish(res);
                const state = (out || err || '').trim() || (p.get_successful() ? 'active' : 'inactive');
                resolve(state);
            } catch (e) {
                reject(e);
            }
        });
    });
}

function accountSubtitle(acc, services) {
    const bits = [acc.id];
    if (acc.plan)
        bits.push(acc.plan);
    bits.push(accountSourceLabel(acc, services).toLowerCase());
    if (acc.hidden)
        bits.push('Hidden');
    return bits.join(' · ');
}

export default class EspialPreferences extends ExtensionPreferences {
    fillPreferencesWindow(window) {
        const settings = this.getSettings();
        const bin = findBin();
        const cancellable = new Gio.Cancellable();
        const procs = new Set();
        const disposables = [];
        window.set_default_size(620, 680);
        installFocusCss(window, disposables);
        window.connect('close-request', () => {
            cancellable.cancel();
            for (const proc of procs) {
                try {
                    proc.force_exit();
                } catch {
                    // ignore already-exited subprocess
                }
            }
            procs.clear();
            for (const dispose of disposables) {
                try {
                    dispose();
                } catch {
                    // ignore disconnected signal
                }
            }
            disposables.length = 0;
            return false;
        });

        const accountsPage = new Adw.PreferencesPage({
            title: 'Accounts',
            icon_name: 'system-users-symbolic',
        });
        const appearancePage = new Adw.PreferencesPage({
            title: 'Appearance & Alerts',
            icon_name: 'preferences-desktop-appearance-symbolic',
        });

        window.add(accountsPage);
        window.add(appearancePage);

        this._buildAppearancePage(appearancePage, settings, disposables);
        hardenFocusContainers(appearancePage);
        this._buildAccountsPage(accountsPage, window, bin, cancellable, procs);
        hardenFocusContainers(accountsPage);
    }

    _buildAppearancePage(page, settings, disposables) {
        const barGroup = new Adw.PreferencesGroup({
            title: 'Top Bar',
            description: 'Customize how Espial appears in the GNOME top panel.',
        });
        page.add(barGroup);

        const posRow = new Adw.ComboRow({
            title: 'Panel position',
            use_markup: false,
            model: Gtk.StringList.new(PANEL_POSITIONS.map(p => p.label)),
        });
        const syncPos = () => Math.max(0, PANEL_POSITIONS.findIndex(p => p.id === settings.get_string('panel-position')));
        posRow.selected = syncPos();
        let posSyncing = false;
        posRow.connect('notify::selected', () => {
            if (posSyncing)
                return;
            const picked = PANEL_POSITIONS[posRow.selected];
            if (picked && settings.get_string('panel-position') !== picked.id)
                settings.set_string('panel-position', picked.id);
        });
        const posChangedId = settings.connect('changed::panel-position', () => {
            posSyncing = true;
            try {
                posRow.selected = syncPos();
            } finally {
                posSyncing = false;
            }
        });
        disposables.push(() => settings.disconnect(posChangedId));
        barGroup.add(posRow);

        const styleRow = new Adw.ComboRow({
            title: 'Display style',
            use_markup: false,
            model: Gtk.StringList.new(PANEL_STYLES.map(s => s.label)),
        });
        styleRow.add_css_class('numeric');
        const syncStyle = () => Math.max(0, PANEL_STYLES.findIndex(s => s.id === settings.get_string('panel-style')));
        styleRow.selected = syncStyle();
        let styleSyncing = false;
        styleRow.connect('notify::selected', () => {
            if (styleSyncing)
                return;
            const picked = PANEL_STYLES[styleRow.selected];
            if (picked && settings.get_string('panel-style') !== picked.id)
                settings.set_string('panel-style', picked.id);
        });
        const styleChangedId = settings.connect('changed::panel-style', () => {
            styleSyncing = true;
            try {
                styleRow.selected = syncStyle();
            } finally {
                styleSyncing = false;
            }
        });
        disposables.push(() => settings.disconnect(styleChangedId));
        barGroup.add(styleRow);

        const resetsRow = new Adw.SwitchRow({
            title: 'Show free resets badge',
            subtitle: 'Display the ↺ count when usable free resets are available',
            use_markup: false,
        });
        settings.bind('show-panel-resets', resetsRow, 'active', Gio.SettingsBindFlags.DEFAULT);
        barGroup.add(resetsRow);

        const tokensRow = new Adw.SwitchRow({
            title: "Show today's token count",
            subtitle: 'Display a compact readout of today’s cached token usage in the top bar',
            use_markup: false,
        });
        settings.bind('show-panel-tokens', tokensRow, 'active', Gio.SettingsBindFlags.DEFAULT);
        barGroup.add(tokensRow);

        const menuGroup = new Adw.PreferencesGroup({
            title: 'Menu',
        });
        page.add(menuGroup);

        const paceRow = new Adw.SwitchRow({
            title: 'Show even-pace markers',
            subtitle: 'Draw a tick showing where an even usage pace would be',
            use_markup: false,
        });
        settings.bind('show-pace-ticks', paceRow, 'active', Gio.SettingsBindFlags.DEFAULT);
        menuGroup.add(paceRow);

        const maxHeightRow = new Adw.SpinRow({
            title: 'Maximum menu height',
            subtitle: 'Maximum scroll height of the popup menu in pixels',
            use_markup: false,
            digits: 0,
            adjustment: new Gtk.Adjustment({
                lower: 360,
                upper: 1000,
                step_increment: 20,
                page_increment: 60,
                value: settings.get_int('menu-max-height'),
            }),
        });
        maxHeightRow.add_css_class('numeric');
        let heightSyncing = false;
        maxHeightRow.connect('notify::value', () => {
            if (heightSyncing)
                return;
            const next = Math.round(maxHeightRow.value);
            if (next >= 360 && next <= 1000 && settings.get_int('menu-max-height') !== next)
                settings.set_int('menu-max-height', next);
        });
        const heightChangedId = settings.connect('changed::menu-max-height', () => {
            heightSyncing = true;
            try {
                maxHeightRow.value = settings.get_int('menu-max-height');
            } finally {
                heightSyncing = false;
            }
        });
        disposables.push(() => settings.disconnect(heightChangedId));
        menuGroup.add(maxHeightRow);

        const notifGroup = new Adw.PreferencesGroup({
            title: 'Notifications',
        });
        page.add(notifGroup);

        const masterRow = new Adw.SwitchRow({
            title: 'Desktop notifications',
            subtitle: 'Alert when quota drops low, resets, or needs re-authentication',
            use_markup: false,
        });
        settings.bind('notifications-enabled', masterRow, 'active', Gio.SettingsBindFlags.DEFAULT);
        notifGroup.add(masterRow);

        const subNotifs = [
            {key: 'notify-low-quota', title: 'Low & empty quota alerts', subtitle: 'Warn below 20%, below 5%, and at 0%'},
            {key: 'notify-resets', title: 'Quota reset & expiring free resets', subtitle: 'Alert on refills and resets expiring soon'},
            {key: 'notify-auth', title: 'Sign-in required alerts', subtitle: 'Alert when an account session expires'},
            {key: 'notify-budget', title: 'Daily usage budget alerts', subtitle: 'Notify once per day when a configured token or cost budget is crossed'},
        ];
        for (const item of subNotifs) {
            const row = new Adw.SwitchRow({
                title: item.title,
                subtitle: item.subtitle,
                use_markup: false,
            });
            settings.bind(item.key, row, 'active', Gio.SettingsBindFlags.DEFAULT);
            settings.bind('notifications-enabled', row, 'sensitive', Gio.SettingsBindFlags.GET);
            notifGroup.add(row);
        }
    }

    async _buildAccountsPage(page, window, bin, cancellable, procs) {
        const toast = msg => {
            try {
                window.add_toast(new Adw.Toast({title: msg, use_markup: false}));
            } catch {
                // fallback if toast fails
            }
        };

        const statusGroup = new Adw.PreferencesGroup();
        const loadingRow = new Adw.ActionRow({
            title: 'Loading accounts…',
            subtitle: 'Reading local espial configuration',
            use_markup: false,
        });
        statusGroup.add(loadingRow);
        page.add(statusGroup);

        const renderedGroups = [];
        const resetDynamicGroups = () => {
            for (const g of renderedGroups.splice(0)) {
                try {
                    page.remove(g);
                } catch {
                    // ignore if already removed
                }
            }
        };

        const loadAndRender = async () => {
            resetDynamicGroups();
            loadingRow.title = 'Loading accounts…';
            loadingRow.subtitle = 'Reading local espial configuration';
            if (!statusGroup.get_parent())
                page.add(statusGroup);

            let data;
            try {
                const out = await runAsync(bin, ['--json', '--cached', '--all'], cancellable, procs);
                data = JSON.parse(out);
            } catch (e) {
                if (isCancelled(e))
                    return;
                loadingRow.title = 'Could not load espial accounts';
                loadingRow.subtitle = `${e.message}. Ensure the espial CLI is installed and on PATH.`;
                const errGroup = new Adw.PreferencesGroup({title: 'Setup Help'});
                const retryRow = new Adw.ActionRow({
                    title: 'Retry loading espial',
                    subtitle: `Looked for binary at ${bin}`,
                    use_markup: false,
                });
                const retryBtn = new Gtk.Button({
                    label: 'Retry',
                    valign: Gtk.Align.CENTER,
                    focus_on_click: false,
                });
                retryBtn.connect('clicked', () => {
                    loadAndRender();
                });
                retryRow.add_suffix(retryBtn);
                errGroup.add(retryRow);

                const openBtn = new Gtk.Button({
                    label: 'Open Guide',
                    valign: Gtk.Align.CENTER,
                    focus_on_click: false,
                });
                const guideRow = new Adw.ActionRow({
                    title: 'Installation guide',
                    subtitle: 'Build and install the espial CLI & systemd service',
                    use_markup: false,
                    activatable_widget: openBtn,
                });
                const openGuide = () => {
                    try {
                        Gtk.show_uri(window, REPO_INSTALL_URL, Gdk.CURRENT_TIME);
                    } catch {
                        toast(`See ${REPO_INSTALL_URL}`);
                    }
                };
                openBtn.connect('clicked', openGuide);
                guideRow.add_suffix(openBtn);
                errGroup.add(guideRow);
                page.add(errGroup);
                renderedGroups.push(errGroup);
                hardenFocusContainers(page);
                return;
            }

            if (statusGroup.get_parent())
                page.remove(statusGroup);
            const accounts = data.accounts ?? [];
            const services = resolveServices(data);

            if (!accounts.length) {
                const emptyGroup = new Adw.PreferencesGroup({title: 'Configured Accounts'});
                emptyGroup.add(new Adw.ActionRow({
                    title: 'No accounts yet',
                    subtitle: 'Run espial add in a terminal to add your first account.',
                    use_markup: false,
                }));
                page.add(emptyGroup);
                renderedGroups.push(emptyGroup);
            } else {
                for (const prov of services) {
                    const mine = accounts.filter(a => a.provider === prov.id);
                    if (!mine.length)
                        continue;
                    const group = new Adw.PreferencesGroup({
                        title: prov.title,
                        description: 'Toggle visibility in the top bar, menu, alerts, and background polling.',
                    });
                    page.add(group);
                    renderedGroups.push(group);
                    let remaining = mine.length;

                    for (const acc of mine) {
                        const row = new Adw.ExpanderRow({
                            title: acc.label,
                            subtitle: accountSubtitle(acc, services),
                            use_markup: false,
                        });

                        const toggle = new Gtk.Switch({
                            active: !acc.hidden,
                            valign: Gtk.Align.CENTER,
                            focus_on_click: false,
                            tooltip_text: 'Show or hide this account in the top bar, menu, alerts, and background polling',
                        });
                        let toggleReverting = false;
                        toggle.connect('notify::active', async () => {
                            if (toggleReverting)
                                return;
                            const show = toggle.active;
                            toggle.sensitive = false;
                            try {
                                await runAsync(bin, [show ? 'show' : 'hide', '--', acc.id], cancellable, procs);
                                acc.hidden = !show;
                                row.subtitle = accountSubtitle(acc, services);
                                toast(show ? `Shown ${acc.label}` : `Hidden ${acc.label}`);
                                if (show) {
                                    runAsync(bin, ['--live', '--only', acc.id, '--json', '--all'], cancellable, procs)
                                        .catch(() => {});
                                }
                            } catch (e) {
                                if (isCancelled(e))
                                    return;
                                toggleReverting = true;
                                try {
                                    toggle.active = !show;
                                } finally {
                                    toggleReverting = false;
                                }
                                toast(`Failed: ${e.message}`);
                            } finally {
                                if (!cancellable.is_cancelled())
                                    toggle.sensitive = true;
                            }
                        });
                        row.add_suffix(toggle);

                        const renameRow = new Adw.EntryRow({
                            title: 'Display name',
                            text: acc.label,
                            show_apply_button: true,
                            use_markup: false,
                        });
                        renameRow.connect('apply', async () => {
                            const next = renameRow.text.trim();
                            if (!next || next === acc.label)
                                return;
                            renameRow.sensitive = false;
                            try {
                                await runAsync(bin, ['rename', '--', acc.id, next], cancellable, procs);
                                acc.label = next;
                                row.title = next;
                                toast(`Renamed to ${next}`);
                            } catch (e) {
                                if (!isCancelled(e))
                                    toast(`Rename failed: ${e.message}`);
                            } finally {
                                if (!cancellable.is_cancelled())
                                    renameRow.sensitive = true;
                            }
                        });
                        row.add_row(renameRow);

                        const removeRow = new Adw.ActionRow({
                            title: 'Remove account',
                            subtitle: acc.shared
                                ? 'Hides from list; app login stays untouched'
                                : 'Removes account configuration from espial',
                            use_markup: false,
                        });
                        const removeBtn = new Gtk.Button({
                            label: 'Remove',
                            valign: Gtk.Align.CENTER,
                            focus_on_click: false,
                        });
                        removeBtn.add_css_class('destructive-action');
                        removeBtn.connect('clicked', () => {
                            const body = 'This removes the account from espial. You can hide it with the switch instead if you only want it out of the way temporarily.';
                            const onResponse = async (_d, resp) => {
                                if (resp !== 'remove')
                                    return;
                                removeBtn.sensitive = false;
                                try {
                                    await runAsync(bin, ['remove', '--', acc.id], cancellable, procs);
                                    group.remove(row);
                                    remaining--;
                                    if (remaining <= 0)
                                        page.remove(group);
                                    toast(`Removed ${acc.label}`);
                                } catch (e) {
                                    if (!isCancelled(e))
                                        toast(`Remove failed: ${e.message}`);
                                } finally {
                                    if (!cancellable.is_cancelled())
                                        removeBtn.sensitive = true;
                                }
                            };

                            if (typeof Adw.AlertDialog === 'function') {
                                const dlg = new Adw.AlertDialog({
                                    heading: `Remove "${acc.label}"?`,
                                    heading_use_markup: false,
                                    body,
                                    body_use_markup: false,
                                });
                                dlg.add_response('cancel', 'Cancel');
                                dlg.add_response('remove', 'Remove');
                                dlg.set_response_appearance('remove', Adw.ResponseAppearance.DESTRUCTIVE);
                                dlg.set_default_response('cancel');
                                dlg.set_close_response('cancel');
                                dlg.connect('response', onResponse);
                                dlg.present(window);
                            } else {
                                const dlg = new Adw.MessageDialog({
                                    transient_for: window,
                                    modal: true,
                                    heading: `Remove "${acc.label}"?`,
                                    heading_use_markup: false,
                                    body,
                                    body_use_markup: false,
                                });
                                dlg.add_response('cancel', 'Cancel');
                                dlg.add_response('remove', 'Remove');
                                dlg.set_response_appearance('remove', Adw.ResponseAppearance.DESTRUCTIVE);
                                dlg.set_default_response('cancel');
                                dlg.connect('response', onResponse);
                                dlg.present();
                            }
                        });
                        removeRow.add_suffix(removeBtn);
                        row.add_row(removeRow);

                        group.add(row);
                    }
                }
            }

            const agGroup = new Adw.PreferencesGroup({title: 'Antigravity Pools'});
            page.add(agGroup);
            renderedGroups.push(agGroup);
            const pools = data.config?.antigravity_pools ?? ['Gemini'];
            const showBothPools = pools.length === 0 || pools.some(p => p.toLowerCase().includes('claude'));
            const poolsRow = new Adw.SwitchRow({
                title: 'Show Claude/GPT pool',
                subtitle: 'Display Antigravity’s 3rd-party model pool alongside Gemini',
                active: showBothPools,
                use_markup: false,
            });
            let poolsReverting = false;
            poolsRow.connect('notify::active', async () => {
                if (poolsReverting)
                    return;
                const active = poolsRow.active;
                const spec = active ? 'both' : 'gemini';
                poolsRow.sensitive = false;
                try {
                    await runAsync(bin, ['config', 'set-pools', spec], cancellable, procs);
                    toast(active ? 'Showing Gemini & Claude/GPT pools' : 'Showing Gemini pool only');
                } catch (e) {
                    if (isCancelled(e))
                        return;
                    poolsReverting = true;
                    try {
                        poolsRow.active = !active;
                    } finally {
                        poolsReverting = false;
                    }
                    toast(`Failed: ${e.message}`);
                } finally {
                    if (!cancellable.is_cancelled())
                        poolsRow.sensitive = true;
                }
            });
            agGroup.add(poolsRow);

            const pollGroup = new Adw.PreferencesGroup({title: 'Background Polling & Daemon'});
            page.add(pollGroup);
            renderedGroups.push(pollGroup);
            const curInterval = data.config?.interval_secs ?? 300;
            let idx = INTERVALS.findIndex(x => x.secs === curInterval);
            if (idx < 0)
                idx = 1;
            let curIdx = idx;
            let intervalReverting = false;
            const intervalRow = new Adw.ComboRow({
                title: 'Check interval',
                subtitle: 'Active accounts are still checked more frequently',
                model: Gtk.StringList.new(INTERVALS.map(x => x.label)),
                selected: curIdx,
                use_markup: false,
            });
            intervalRow.add_css_class('numeric');
            intervalRow.connect('notify::selected', async () => {
                if (intervalReverting)
                    return;
                const nextIdx = intervalRow.selected;
                const picked = INTERVALS[nextIdx];
                if (!picked)
                    return;
                intervalRow.sensitive = false;
                try {
                    await runAsync(bin, ['config', 'set-interval', String(picked.secs)], cancellable, procs);
                    curIdx = nextIdx;
                    toast(`Polling interval set to ${picked.label}`);
                } catch (e) {
                    if (isCancelled(e))
                        return;
                    intervalReverting = true;
                    try {
                        intervalRow.selected = curIdx;
                    } finally {
                        intervalReverting = false;
                    }
                    toast(`Failed: ${e.message}`);
                } finally {
                    if (!cancellable.is_cancelled())
                        intervalRow.sensitive = true;
                }
            });
            pollGroup.add(intervalRow);

            const daemonRow = new Adw.ActionRow({
                title: 'Background service (espial.service)',
                subtitle: 'Checking systemd user unit…',
                use_markup: false,
            });
            const daemonBadge = new Gtk.Label({
                label: 'Checking',
                valign: Gtk.Align.CENTER,
                margin_end: 6,
            });
            daemonBadge.add_css_class('caption');
            daemonBadge.add_css_class('dim-label');
            const restartBtn = new Gtk.Button({
                label: 'Restart',
                valign: Gtk.Align.CENTER,
                sensitive: false,
                focus_on_click: false,
            });
            const setDaemonBadge = state => {
                daemonBadge.remove_css_class('success');
                daemonBadge.remove_css_class('warning');
                daemonBadge.remove_css_class('dim-label');
                restartBtn.remove_css_class('suggested-action');
                if (state === 'active') {
                    daemonBadge.label = 'Active';
                    daemonBadge.add_css_class('success');
                } else if (state === 'unavailable') {
                    daemonBadge.label = 'Unavailable';
                    daemonBadge.add_css_class('dim-label');
                } else {
                    daemonBadge.label = state.charAt(0).toUpperCase() + state.slice(1);
                    daemonBadge.add_css_class('warning');
                    restartBtn.add_css_class('suggested-action');
                }
            };
            const refreshDaemonState = async () => {
                try {
                    const state = await querySystemdState(cancellable, procs);
                    daemonRow.subtitle = `Status: ${state}`;
                    setDaemonBadge(state);
                    restartBtn.label = state === 'active' ? 'Restart' : 'Start';
                    restartBtn.sensitive = true;
                } catch (e) {
                    if (isCancelled(e))
                        return;
                    daemonRow.subtitle = `Unavailable (${e.message})`;
                    setDaemonBadge('unavailable');
                    restartBtn.sensitive = false;
                }
            };
            restartBtn.connect('clicked', async () => {
                restartBtn.sensitive = false;
                try {
                    await runAsync('systemctl', ['--user', 'restart', 'espial.service'], cancellable, procs);
                    toast('Restarted espial.service');
                } catch (e) {
                    if (!isCancelled(e))
                        toast(`Daemon restart failed: ${e.message}`);
                } finally {
                    if (!cancellable.is_cancelled())
                        await refreshDaemonState();
                }
            });
            daemonRow.add_suffix(daemonBadge);
            daemonRow.add_suffix(restartBtn);
            pollGroup.add(daemonRow);
            refreshDaemonState();

            const budgetGroup = new Adw.PreferencesGroup({
                title: 'Daily Usage Budgets (Optional)',
                description: 'Disabled by default. Enter e.g. 200M or 15.00 (empty or off to disable). Track daily burn in the Usage view and optional alerts.',
            });
            page.add(budgetGroup);
            renderedGroups.push(budgetGroup);

            const curTokBudget = data.config?.daily_token_budget ?? null;
            const tokBudgetRow = new Adw.EntryRow({
                title: 'Daily token budget',
                tooltip_text: 'Enter a positive number like 500K, 200M, 1.5B, or off to disable',
                text: curTokBudget ? fmtTokensCompact(curTokBudget) : '',
                show_apply_button: true,
                use_markup: false,
            });
            tokBudgetRow.add_css_class('numeric');
            tokBudgetRow.connect('apply', async () => {
                const check = parseBudgetInput('token', tokBudgetRow.text);
                if (!check.ok) {
                    toast(check.error);
                    return;
                }
                tokBudgetRow.sensitive = false;
                try {
                    await runAsync(bin, ['config', 'set-token-budget', check.value], cancellable, procs);
                    tokBudgetRow.text = check.value === 'off' ? '' : check.value;
                    toast(check.value === 'off' ? 'Daily token budget disabled' : `Daily token budget set to ${check.value}`);
                } catch (e) {
                    if (!isCancelled(e))
                        toast(`Update failed: ${e.message}`);
                } finally {
                    if (!cancellable.is_cancelled())
                        tokBudgetRow.sensitive = true;
                }
            });
            budgetGroup.add(tokBudgetRow);

            const curCostBudget = data.config?.daily_cost_budget_usd ?? null;
            const costBudgetRow = new Adw.EntryRow({
                title: 'Daily API-est. cost budget (USD)',
                tooltip_text: 'Enter an amount in USD like 15.00, or off to disable',
                text: typeof curCostBudget === 'number' && Number.isFinite(curCostBudget) ? curCostBudget.toFixed(2) : '',
                show_apply_button: true,
                use_markup: false,
            });
            costBudgetRow.add_css_class('numeric');
            costBudgetRow.connect('apply', async () => {
                const check = parseBudgetInput('cost', costBudgetRow.text);
                if (!check.ok) {
                    toast(check.error);
                    return;
                }
                costBudgetRow.sensitive = false;
                try {
                    await runAsync(bin, ['config', 'set-cost-budget', check.value], cancellable, procs);
                    costBudgetRow.text = check.value === 'off' ? '' : Number(check.value).toFixed(2);
                    toast(check.value === 'off' ? 'Daily cost budget disabled' : `Daily cost budget set to $${Number(check.value).toFixed(2)}`);
                } catch (e) {
                    if (!isCancelled(e))
                        toast(`Update failed: ${e.message}`);
                } finally {
                    if (!cancellable.is_cancelled())
                        costBudgetRow.sensitive = true;
                }
            });
            budgetGroup.add(costBudgetRow);

            const mcpGroup = new Adw.PreferencesGroup({
                title: 'AI Agents (MCP)',
                description: 'Read-only quota context for Codex CLI, Claude Code, Cursor, VS Code, Zed, and Antigravity.',
            });
            page.add(mcpGroup);
            renderedGroups.push(mcpGroup);

            const mcpRow = new Adw.ActionRow({
                title: 'MCP Server Configuration',
                subtitle: 'Loading espial mcp --print-config…',
                use_markup: false,
            });
            const copyBtn = new Gtk.Button({
                label: 'Copy JSON',
                valign: Gtk.Align.CENTER,
                sensitive: false,
                focus_on_click: false,
                tooltip_text: 'Copy read-only MCP server JSON configuration to the clipboard',
            });
            let mcpConfigJson = '';
            copyBtn.connect('clicked', () => {
                if (!mcpConfigJson)
                    return;
                try {
                    const clip = Gdk.Display.get_default()?.get_clipboard();
                    if (clip) {
                        clip.set(mcpConfigJson);
                        toast('Copied MCP JSON config to clipboard');
                    } else {
                        toast('Clipboard unavailable');
                    }
                } catch (e) {
                    toast(`Copy failed: ${e.message}`);
                }
            });
            mcpRow.add_suffix(copyBtn);
            mcpGroup.add(mcpRow);

            runAsync(bin, ['mcp', '--print-config'], cancellable, procs)
                .then(out => {
                    JSON.parse(out);
                    mcpConfigJson = out.trim();
                    mcpRow.subtitle = `Command: ${bin} mcp (read-only stdio)`;
                    copyBtn.sensitive = true;
                })
                .catch(e => {
                    if (!isCancelled(e))
                        mcpRow.subtitle = `Unavailable (${e.message})`;
                });
            hardenFocusContainers(page);
        };

        await loadAndRender();
    }
}
