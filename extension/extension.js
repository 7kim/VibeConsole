// VibeConsole window control: GNOME Shell can minimize, close and raise any app's windows;
// a Wayland client cannot. Launcher pads ask through this session-bus service.
import GLib from 'gi://GLib';
import Gio from 'gi://Gio';
import Shell from 'gi://Shell';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const IFACE = `<node>
  <interface name="org.vibeconsole.Windows">
    <method name="State">
      <arg type="s" direction="in" name="app"/>
      <arg type="s" direction="out" name="state"/>
    </method>
    <method name="Focused">
      <arg type="s" direction="out" name="app"/>
    </method>
    <method name="FocusedTitle">
      <arg type="s" direction="out" name="title"/>
    </method>
    <method name="ActivateTitle">
      <arg type="s" direction="in" name="title"/>
      <arg type="u" direction="out" name="windows"/>
    </method>
    <signal name="FocusChanged">
      <arg type="s" name="title"/>
    </signal>
    <method name="Version">
      <arg type="u" direction="out" name="version"/>
    </method>
    <method name="Apply">
      <arg type="s" direction="in" name="app"/>
      <arg type="s" direction="in" name="action"/>
      <arg type="u" direction="out" name="windows"/>
    </method>
  </interface>
</node>`;

class Windows {
    constructor(version) {
        this._version = version;
    }

    // v7.7 ticket 230: metadata.json's version, so doctor can tell this running copy is
    // older than the one installed on disk (GNOME Shell loads a new one only at login).
    Version() {
        return this._version;
    }

    // Windows the Shell attributes to the desktop entry `app` (e.g. org.gnome.Ptyxis.desktop).
    _windows(app) {
        const shellApp = Shell.AppSystem.get_default().lookup_app(app);
        if (!shellApp)
            throw new Error(`unknown application ${app}`);
        return [shellApp, shellApp.get_windows().filter(w => !w.skip_taskbar)];
    }

    // none | minimized | background | focused
    State(app) {
        const [, windows] = this._windows(app);
        if (windows.length === 0)
            return 'none';
        if (windows.every(w => w.minimized))
            return 'minimized';
        return windows.some(w => w.has_focus()) ? 'focused' : 'background';
    }

    // The focused window's desktop ID (v7 app profiles), or '' when none is known.
    Focused() {
        const app = Shell.WindowTracker.get_default().focus_app;
        return app?.get_id() ?? '';
    }

    // v7.7 ticket 208: the focused window's title, so VibeConsole can tell its own terminal
    // (it sets that title) from every other window; '' when nothing is focused.
    FocusedTitle() {
        return global.display.focus_window?.get_title() ?? '';
    }

    // v7.9 ticket 248: bring back the one window titled exactly `title` (the window that was in
    // front before VibeConsole's listening window). Returns how many windows have that title;
    // only exactly one is activated, never a guess between two.
    ActivateTitle(title) {
        const windows = global.get_window_actors()
            .map(actor => actor.get_meta_window())
            .filter(w => w && !w.skip_taskbar && w.get_title() === title);
        if (windows.length === 1) {
            if (windows[0].minimized)
                windows[0].unminimize();
            Main.activateWindow(windows[0], global.get_current_time());
        }
        return windows.length;
    }

    // minimize | close | restore; returns how many windows it acted on.
    Apply(app, action) {
        const [, windows] = this._windows(app);
        const time = global.get_current_time();
        if (action === 'minimize')
            windows.forEach(w => w.minimize());
        else if (action === 'close')
            windows.forEach(w => w.delete(time));
        else if (action === 'restore' && windows.length > 0) {
            // Shell.App.activate() leaves minimized windows minimized (GNOME 50).
            windows.filter(w => w.minimized).forEach(w => w.unminimize());
            Main.activateWindow(windows[0], time);
        }
        else if (action !== 'restore')
            throw new Error(`unknown action ${action}`);
        return windows.length;
    }
}

export default class VibeConsoleWindows extends Extension {
    enable() {
        this._object = Gio.DBusExportedObject.wrapJSObject(IFACE,
            new Windows(this.metadata.version ?? 0));
        this._object.export(Gio.DBus.session, '/org/vibeconsole/Windows');
        // v7.9 ticket 249: announce each focus change, and each title change of the focused
        // window (a terminal sets its title after it takes focus). Only the title is sent.
        this._focus = global.display.connect('notify::focus-window', () => this._follow());
        this._follow();
        this._owner = Gio.bus_own_name(Gio.BusType.SESSION, 'org.vibeconsole.Windows',
            Gio.BusNameOwnerFlags.NONE, null, null, null);
    }

    _announce() {
        const title = global.display.focus_window?.get_title() ?? '';
        this._object?.emit_signal('FocusChanged', new GLib.Variant('(s)', [title]));
    }

    // Stops following the earlier window's title; one that just closed may be disposed.
    _unfollow() {
        try {
            this._titled?.window.disconnect(this._titled.id);
        } catch {}
        this._titled = null;
    }

    _follow() {
        this._unfollow();
        const window = global.display.focus_window;
        if (window)
            this._titled = {window, id: window.connect('notify::title', () => this._announce())};
        this._announce();
    }

    disable() {
        global.display.disconnect(this._focus);
        this._unfollow();
        Gio.bus_unown_name(this._owner);
        this._object.unexport();
        this._object = null;
    }
}
