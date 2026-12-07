// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
// Test driver for dev/shelltest/run.sh: logs the panel and menu text, opens the menu,
// expands accounts matching $ESPIAL_TEST_EXPAND, optionally opens settings ($ESPIAL_TEST_SETTINGS=1),
// and saves screenshots to $ESPIAL_TEST_OUT.
import GLib from 'gi://GLib';
import Gio from 'gi://Gio';
import St from 'gi://St';
import Shell from 'gi://Shell';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

function findActors(actor, styleClass, out = []) {
    if (!actor)
        return out;
    if (actor.has_style_class_name?.(styleClass))
        out.push(actor);
    for (const c of actor.get_children?.() ?? [])
        findActors(c, styleClass, out);
    return out;
}

function texts(actor, acc = []) {
    for (const c of actor.get_children?.() ?? []) {
        if (c instanceof St.Label && c.text)
            acc.push(c.text);
        texts(c, acc);
    }
    return acc;
}

function shot(path, done) {
    const stream = Gio.File.new_for_path(path).replace(null, false, Gio.FileCreateFlags.NONE, null);
    new Shell.Screenshot().screenshot(false, stream, (o, res) => {
        try {
            o.screenshot_finish(res);
        } catch (e) {
            console.log(`ESPIAL-TEST shot error ${e}`);
        }
        stream.close(null);
        done();
    });
}

export default class extends Extension {
    enable() {
        const out = GLib.getenv('ESPIAL_TEST_OUT');
        const expand = GLib.getenv('ESPIAL_TEST_EXPAND');
        const openSettings = GLib.getenv('ESPIAL_TEST_SETTINGS') === '1';
        this._timers = new Set();
        const later = (secs, fn) => {
            const id = GLib.timeout_add(GLib.PRIORITY_DEFAULT, secs, () => {
                this._timers.delete(id);
                fn();
                return GLib.SOURCE_REMOVE;
            });
            this._timers.add(id);
        };

        later(8000, () => {
            Main.overview.hide();
            const ind = Main.panel.statusArea['espial@hamza-gouda'];
            if (!ind) {
                console.log('ESPIAL-TEST indicator missing');
                return;
            }
            console.log(`ESPIAL-TEST panel: ${texts(ind).join(' | ')}`);
            ind.menu.open(false);
            later(1500, () => {
                const menuTexts = texts(ind.menu.box);
                console.log(`ESPIAL-TEST menu-open: ${ind.menu.isOpen}`);
                console.log(`ESPIAL-TEST menu: ${menuTexts.join(' | ')}`);
                if (!ind.menu.isOpen || !menuTexts.length)
                    console.log('ESPIAL-TEST ERROR: menu did not open or rendered empty');
                shot(`${out}/menu.png`, () => {
                    if (openSettings) {
                        const gear = findActors(ind.menu.box, 'esp-settings-btn')[0];
                        if (gear)
                            gear.emit('clicked', 1);
                        later(800, () => {
                            shot(`${out}/menu-settings.png`, () => console.log('ESPIAL-TEST done'));
                        });
                        return;
                    }
                    if (expand) {
                        const re = new RegExp(expand);
                        for (const btn of findActors(ind.menu.box, 'esp-account')) {
                            if (re.test(texts(btn).join(' ')))
                                btn.activate();
                        }
                    }
                    later(800, () => {
                        shot(`${out}/menu-expanded.png`, () => console.log('ESPIAL-TEST done'));
                    });
                });
            });
        });
    }

    disable() {
        for (const id of this._timers ?? [])
            GLib.source_remove(id);
        this._timers?.clear();
    }
}
