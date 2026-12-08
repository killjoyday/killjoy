// Killjoy GNOME Shell extension (GNOME 45–50 ESM format).
// Exports day.killjoy.GnomeShell at /day/killjoy/GnomeShell on the session D-Bus
// so killjoyd can observe the focused window, close blocked windows, and toggle
// compositor grayscale on GNOME Wayland.

import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const BUS_NAME = 'day.killjoy.GnomeShell';
const OBJECT_PATH = '/day/killjoy/GnomeShell';
const GRAYSCALE_EFFECT_NAME = 'killjoy-grayscale';

const IFACE_XML = `
<node>
  <interface name="day.killjoy.GnomeShell">
    <method name="Ping">
      <arg type="s" direction="out" name="version"/>
    </method>
    <method name="GetFocusedWindow">
      <arg type="s" direction="out" name="json"/>
    </method>
    <method name="ListWindows">
      <arg type="s" direction="out" name="json"/>
    </method>
    <method name="CloseWindow">
      <arg type="u" direction="in" name="id"/>
      <arg type="b" direction="out" name="closed"/>
    </method>
    <method name="SetGrayscale">
      <arg type="b" direction="in" name="enabled"/>
      <arg type="b" direction="out" name="ok"/>
    </method>
    <signal name="FocusChanged">
      <arg type="s" name="json"/>
    </signal>
  </interface>
</node>`;

export default class KilljoyExtension extends Extension {
    enable() {
        this._trackedWin = null;
        this._titleSig = 0;
        this._wmClassSig = 0;
        this._lastPayload = null;

        this._dbus = Gio.DBusExportedObject.wrapJSObject(IFACE_XML, this);
        this._dbus.export(Gio.DBus.session, OBJECT_PATH);
        this._ownerId = Gio.bus_own_name(
            Gio.BusType.SESSION,
            BUS_NAME,
            Gio.BusNameOwnerFlags.NONE,
            null,
            null,
            null
        );

        this._focusSig = global.display.connect('notify::focus-window', () => {
            this._onFocusChanged();
        });
        this._onFocusChanged();
    }

    disable() {
        this._disconnectTrackedWindow();
        if (this._focusSig) {
            global.display.disconnect(this._focusSig);
            this._focusSig = 0;
        }
        this.SetGrayscale(false);
        if (this._dbus) {
            this._dbus.unexport();
            this._dbus = null;
        }
        if (this._ownerId) {
            Gio.bus_unown_name(this._ownerId);
            this._ownerId = 0;
        }
        this._lastPayload = null;
    }

    _disconnectTrackedWindow() {
        if (this._trackedWin) {
            if (this._titleSig) {
                this._trackedWin.disconnect(this._titleSig);
                this._titleSig = 0;
            }
            if (this._wmClassSig) {
                this._trackedWin.disconnect(this._wmClassSig);
                this._wmClassSig = 0;
            }
            this._trackedWin = null;
        }
    }

    _serializeWindow(win) {
        if (!win) {
            return null;
        }
        const tracker = Shell.WindowTracker.get_default();
        const app = tracker.get_window_app(win);
        return {
            id: win.get_id(),
            wm_class: win.get_wm_class() || '',
            wm_class_instance: win.get_wm_class_instance() || '',
            gtk_application_id: win.get_gtk_application_id() || '',
            desktop_id: app ? (app.get_id() || '') : '',
            title: win.get_title() || '',
            pid: win.get_pid(),
        };
    }

    _emitCurrentFocus() {
        const payload = JSON.stringify(this._serializeWindow(global.display.focus_window));
        if (payload === this._lastPayload) {
            return;
        }
        this._lastPayload = payload;
        if (this._dbus) {
            this._dbus.emit_signal('FocusChanged', new GLib.Variant('(s)', [payload]));
        }
    }

    _onFocusChanged() {
        this._disconnectTrackedWindow();
        const win = global.display.focus_window;
        if (win) {
            this._trackedWin = win;
            this._titleSig = win.connect('notify::title', () => this._emitCurrentFocus());
            this._wmClassSig = win.connect('notify::wm-class', () => this._emitCurrentFocus());
        }
        this._emitCurrentFocus();
    }

    Ping() {
        return '1';
    }

    GetFocusedWindow() {
        return JSON.stringify(this._serializeWindow(global.display.focus_window));
    }

    ListWindows() {
        const out = [];
        for (const actor of global.get_window_actors()) {
            const win = actor.get_meta_window();
            if (win && !win.is_skip_taskbar()) {
                out.push(this._serializeWindow(win));
            }
        }
        return JSON.stringify(out);
    }

    CloseWindow(id) {
        for (const actor of global.get_window_actors()) {
            const win = actor.get_meta_window();
            if (win && win.get_id() === id) {
                win.delete(global.get_current_time());
                return true;
            }
        }
        return false;
    }

    SetGrayscale(enabled) {
        if (enabled) {
            if (!Main.uiGroup.get_effect(GRAYSCALE_EFFECT_NAME)) {
                Main.uiGroup.add_effect_with_name(
                    GRAYSCALE_EFFECT_NAME,
                    new Clutter.DesaturateEffect({factor: 1.0})
                );
            }
        } else {
            Main.uiGroup.remove_effect_by_name(GRAYSCALE_EFFECT_NAME);
        }
        return true;
    }
}
