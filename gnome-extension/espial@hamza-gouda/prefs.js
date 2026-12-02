// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later

import Adw from 'gi://Adw';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Gtk from 'gi://Gtk';

import {ExtensionPreferences} from 'resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js';

const PROVIDERS = [
    {id: 'codex', title: 'Codex'},
    {id: 'antigravity', title: 'Antigravity'},
    {id: 'claude', title: 'Claude'},
    {id: 'zai', title: 'Z.ai (GLM)'},
];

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

function findBin() {
    return GLib.find_program_in_path('espial') ??
        GLib.build_filenamev([GLib.get_home_dir(), '.local', 'bin', 'espial']);
}

function runAsync(bin, args, cancellable) {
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
        proc.communicate_utf8_async(null, cancellable, (p, res) => {
            try {
                const [, out, err] = p.communicate_utf8_finish(res);
                if (p.get_successful())
                    resolve(out ?? '');
                else
                    reject(new Error(err?.trim() || `exit ${p.get_exit_status()}`));
            } catch (e) {
                reject(e);
            }
        });
    });
}

function accountSubtitle(acc) {
    const bits = [acc.id];
    if (acc.plan)
        bits.push(acc.plan);
    bits.push(acc.provider === 'antigravity' ? 'via app' : acc.shared ? 'app login' : 'own login');
    if (acc.hidden)
        bits.push('Hidden');
    return bits.join(' · ');
}

export default class EspialPreferences extends ExtensionPreferences {
    fillPreferencesWindow(window) {
        const settings = this.getSettings();
        const bin = findBin();
        const cancellable = new Gio.Cancellable();
        window.set_default_size(620, 680);
        window.connect('close-request', () => {
            cancellable.cancel();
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

        this._buildAppearancePage(appearancePage, settings);
        this._buildAccountsPage(accountsPage, window, bin, cancellable);
    }

    _buildAppearancePage(page, settings) {
        const barGroup = new Adw.PreferencesGroup({
            title: 'Top Bar',
            description: 'Customize how Espial appears in the GNOME top panel.',
        });
        page.add(barGroup);

        const posRow = new Adw.ComboRow({
            title: 'Panel position',
            model: Gtk.StringList.new(PANEL_POSITIONS.map(p => p.label)),
        });
        const curPos = Math.max(0, PANEL_POSITIONS.findIndex(p => p.id === settings.get_string('panel-position')));
        posRow.selected = curPos;
        posRow.connect('notify::selected', () => {
            const picked = PANEL_POSITIONS[posRow.selected];
            if (picked)
                settings.set_string('panel-position', picked.id);
        });
        barGroup.add(posRow);

        const styleRow = new Adw.ComboRow({
            title: 'Display style',
            model: Gtk.StringList.new(PANEL_STYLES.map(s => s.label)),
        });
        const curStyle = Math.max(0, PANEL_STYLES.findIndex(s => s.id === settings.get_string('panel-style')));
        styleRow.selected = curStyle;
        styleRow.connect('notify::selected', () => {
            const picked = PANEL_STYLES[styleRow.selected];
            if (picked)
                settings.set_string('panel-style', picked.id);
        });
        barGroup.add(styleRow);

        const resetsRow = new Adw.SwitchRow({
            title: 'Show free resets badge',
            subtitle: 'Display the ↺ count when usable free resets are available',
        });
        settings.bind('show-panel-resets', resetsRow, 'active', Gio.SettingsBindFlags.DEFAULT);
        barGroup.add(resetsRow);

        const menuGroup = new Adw.PreferencesGroup({
            title: 'Menu',
        });
        page.add(menuGroup);

        const paceRow = new Adw.SwitchRow({
            title: 'Show even-pace markers',
            subtitle: 'Draw a tick showing where an even usage pace would be',
        });
        settings.bind('show-pace-ticks', paceRow, 'active', Gio.SettingsBindFlags.DEFAULT);
        menuGroup.add(paceRow);

        const notifGroup = new Adw.PreferencesGroup({
            title: 'Notifications',
        });
        page.add(notifGroup);

        const masterRow = new Adw.SwitchRow({
            title: 'Desktop notifications',
            subtitle: 'Alert when quota drops low, resets, or needs re-authentication',
        });
        settings.bind('notifications-enabled', masterRow, 'active', Gio.SettingsBindFlags.DEFAULT);
        notifGroup.add(masterRow);

        const subNotifs = [
            {key: 'notify-low-quota', title: 'Low & empty quota alerts', subtitle: 'Warn below 20%, below 5%, and at 0%'},
            {key: 'notify-resets', title: 'Quota reset & expiring free resets', subtitle: 'Alert on refills and resets expiring soon'},
            {key: 'notify-auth', title: 'Sign-in required alerts', subtitle: 'Alert when an account session expires'},
        ];
        for (const item of subNotifs) {
            const row = new Adw.SwitchRow({title: item.title, subtitle: item.subtitle});
            settings.bind(item.key, row, 'active', Gio.SettingsBindFlags.DEFAULT);
            settings.bind('notifications-enabled', row, 'sensitive', Gio.SettingsBindFlags.GET);
            notifGroup.add(row);
        }
    }

    async _buildAccountsPage(page, window, bin, cancellable) {
        const statusGroup = new Adw.PreferencesGroup();
        const loadingRow = new Adw.ActionRow({
            title: 'Loading accounts…',
            subtitle: 'Reading local espial configuration',
        });
        statusGroup.add(loadingRow);
        page.add(statusGroup);

        let data;
        try {
            const out = await runAsync(bin, ['--json', '--cached', '--all'], cancellable);
            data = JSON.parse(out);
        } catch (e) {
            if (e.matches?.(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED))
                return;
            loadingRow.title = 'Could not load espial accounts';
            loadingRow.subtitle = e.message;
            return;
        }

        page.remove(statusGroup);
        const accounts = data.accounts ?? [];

        const toast = msg => {
            try {
                window.add_toast(new Adw.Toast({title: msg}));
            } catch {
                // fallback if toast fails
            }
        };

        if (!accounts.length) {
            const emptyGroup = new Adw.PreferencesGroup({title: 'Configured Accounts'});
            emptyGroup.add(new Adw.ActionRow({
                title: 'No accounts yet',
                subtitle: 'Run `espial add` in a terminal to add your first account.',
            }));
            page.add(emptyGroup);
        } else {
            for (const prov of PROVIDERS) {
                const mine = accounts.filter(a => a.provider === prov.id);
                if (!mine.length)
                    continue;
                const group = new Adw.PreferencesGroup({
                    title: prov.title,
                    description: 'Toggle visibility in the top bar, menu, alerts, and background polling.',
                });
                page.add(group);

                for (const acc of mine) {
                    const row = new Adw.ExpanderRow({
                        title: acc.label,
                        subtitle: accountSubtitle(acc),
                    });

                    const toggle = new Gtk.Switch({
                        active: !acc.hidden,
                        valign: Gtk.Align.CENTER,
                    });
                    toggle.connect('notify::active', async () => {
                        const show = toggle.active;
                        toggle.sensitive = false;
                        try {
                            await runAsync(bin, [show ? 'show' : 'hide', acc.id], cancellable);
                            acc.hidden = !show;
                            row.subtitle = accountSubtitle(acc);
                            toast(show ? `Shown ${acc.label}` : `Hidden ${acc.label}`);
                            if (show) {
                                runAsync(bin, ['--live', '--only', acc.id, '--json', '--all'], cancellable)
                                    .catch(() => {});
                            }
                        } catch (e) {
                            toggle.active = !show;
                            toast(`Failed: ${e.message}`);
                        } finally {
                            toggle.sensitive = true;
                        }
                    });
                    row.add_suffix(toggle);

                    const renameRow = new Adw.EntryRow({
                        title: 'Display name',
                        text: acc.label,
                        show_apply_button: true,
                    });
                    renameRow.connect('apply', async () => {
                        const next = renameRow.text.trim();
                        if (!next || next === acc.label)
                            return;
                        try {
                            await runAsync(bin, ['rename', acc.id, next], cancellable);
                            acc.label = next;
                            row.title = next;
                            toast(`Renamed to ${next}`);
                        } catch (e) {
                            toast(`Rename failed: ${e.message}`);
                        }
                    });
                    row.add_row(renameRow);

                    const removeRow = new Adw.ActionRow({
                        title: 'Remove account',
                        subtitle: acc.shared
                            ? 'Hides from list; app login stays untouched'
                            : 'Removes account configuration from espial',
                    });
                    const removeBtn = new Gtk.Button({
                        label: 'Remove',
                        valign: Gtk.Align.CENTER,
                    });
                    removeBtn.add_css_class('destructive-action');
                    removeBtn.connect('clicked', () => {
                        const dlg = new Adw.MessageDialog({
                            transient_for: window,
                            modal: true,
                            heading: `Remove "${acc.label}"?`,
                            body: 'This removes the account from espial. You can hide it with the switch instead if you only want it out of the way temporarily.',
                        });
                        dlg.add_response('cancel', 'Cancel');
                        dlg.add_response('remove', 'Remove');
                        dlg.set_response_appearance('remove', Adw.ResponseAppearance.DESTRUCTIVE);
                        dlg.set_default_response('cancel');
                        dlg.connect('response', async (_d, resp) => {
                            if (resp !== 'remove')
                                return;
                            try {
                                await runAsync(bin, ['remove', acc.id], cancellable);
                                group.remove(row);
                                toast(`Removed ${acc.label}`);
                            } catch (e) {
                                toast(`Remove failed: ${e.message}`);
                            }
                        });
                        dlg.present();
                    });
                    removeRow.add_suffix(removeBtn);
                    row.add_row(removeRow);

                    group.add(row);
                }
            }
        }

        const agGroup = new Adw.PreferencesGroup({title: 'Antigravity Pools'});
        page.add(agGroup);
        const pools = data.config?.antigravity_pools ?? ['Gemini'];
        const showBothPools = pools.length === 0 || pools.some(p => p.toLowerCase().includes('claude'));
        const poolsRow = new Adw.SwitchRow({
            title: 'Show Claude/GPT pool',
            subtitle: 'Display Antigravity’s 3rd-party model pool alongside Gemini',
            active: showBothPools,
        });
        poolsRow.connect('notify::active', async () => {
            const spec = poolsRow.active ? 'both' : 'gemini';
            try {
                await runAsync(bin, ['config', 'set-pools', spec], cancellable);
                toast(poolsRow.active ? 'Showing Gemini & Claude/GPT pools' : 'Showing Gemini pool only');
            } catch (e) {
                toast(`Failed: ${e.message}`);
            }
        });
        agGroup.add(poolsRow);

        const pollGroup = new Adw.PreferencesGroup({title: 'Background Polling'});
        page.add(pollGroup);
        const curInterval = data.config?.interval_secs ?? 300;
        let idx = INTERVALS.findIndex(x => x.secs === curInterval);
        if (idx < 0)
            idx = 1;
        const intervalRow = new Adw.ComboRow({
            title: 'Check interval',
            subtitle: 'Active accounts are still checked more frequently',
            model: Gtk.StringList.new(INTERVALS.map(x => x.label)),
            selected: idx,
        });
        intervalRow.connect('notify::selected', async () => {
            const picked = INTERVALS[intervalRow.selected];
            if (!picked)
                return;
            try {
                await runAsync(bin, ['config', 'set-interval', String(picked.secs)], cancellable);
                toast(`Polling interval set to ${picked.label}`);
            } catch (e) {
                toast(`Failed: ${e.message}`);
            }
        });
        pollGroup.add(intervalRow);
    }
}
