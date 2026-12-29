// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
// Test driver for dev/shelltest/run.sh: logs the panel and menu text, opens the menu,
// expands accounts matching $ESPIAL_TEST_EXPAND, optionally opens settings ($ESPIAL_TEST_SETTINGS=1),
// or drives the interactive Usage view ($ESPIAL_TEST_USAGE=1), and saves screenshots to $ESPIAL_TEST_OUT.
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

function scrollMenu(ind, frac) {
    const sv = ind._scroll;
    const adj = sv?.vadjustment ?? sv?.vscroll?.adjustment;
    if (!adj)
        return;
    const maxScroll = Math.max(0, adj.upper - adj.page_size);
    adj.value = Math.round(maxScroll * frac);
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

function clickClass(root, cls) {
    const btn = findActors(root, cls)[0];
    if (!btn) {
        console.log(`ESPIAL-TEST ERROR: button .${cls} not found`);
        return false;
    }
    btn.emit('clicked', 1);
    return true;
}

export default class extends Extension {
    enable() {
        const out = GLib.getenv('ESPIAL_TEST_OUT');
        const expand = GLib.getenv('ESPIAL_TEST_EXPAND');
        const openSettings = GLib.getenv('ESPIAL_TEST_SETTINGS') === '1';
        const openUsage = GLib.getenv('ESPIAL_TEST_USAGE') === '1';
        this._timers = new Set();
        const later = (ms, fn) => {
            const id = GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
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
                        clickClass(ind.menu.box, 'esp-settings-btn');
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
                    later(600, () => {
                        scrollMenu(ind, 0.72);
                        later(400, () => {
                            shot(`${out}/menu-expanded.png`, () => {
                                if (!openUsage) {
                                    console.log('ESPIAL-TEST done');
                                    return;
                                }
                                scrollMenu(ind, 0);
                                later(250, () => {
                                    clickClass(ind.menu.box, 'esp-usage-card');
                                    later(900, () => {
                                        console.log(`ESPIAL-TEST usage-today: ${texts(ind.menu.box).join(' | ')}`);
                                        shot(`${out}/usage-today.png`, () => {
                                            clickClass(ind.menu.box, 'esp-period-week');
                                            later(900, () => {
                                                console.log(`ESPIAL-TEST usage-7d: ${texts(ind.menu.box).join(' | ')}`);
                                                shot(`${out}/usage-7d.png`, () => {
                                                    scrollMenu(ind, 0.75);
                                                    later(400, () => {
                                                        shot(`${out}/usage-7d-bottom.png`, () => {
                                                            scrollMenu(ind, 0);
                                                            later(250, () => {
                                                                clickClass(ind.menu.box, 'esp-chip-claude');
                                                                later(800, () => {
                                                                    console.log(`ESPIAL-TEST usage-7d-claude: ${texts(ind.menu.box).join(' | ')}`);
                                                                    shot(`${out}/usage-7d-claude.png`, () => {
                                                                        clickClass(ind.menu.box, 'esp-chip-all');
                                                                        later(450, () => {
                                                                            clickClass(ind.menu.box, 'esp-period-month');
                                                                            later(800, () => {
                                                                                console.log(`ESPIAL-TEST usage-30d: ${texts(ind.menu.box).join(' | ')}`);
                                                                                scrollMenu(ind, 0.45);
                                                                                later(400, () => {
                                                                                    shot(`${out}/usage-30d.png`, () => console.log('ESPIAL-TEST done'));
                                                                                });
                                                                            });
                                                                        });
                                                                    });
                                                                });
                                                            });
                                                        });
                                                    });
                                                });
                                            });
                                        });
                                    });
                                });
                            });
                        });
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
