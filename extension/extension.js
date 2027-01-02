// VibeConsole window control: GNOME Shell can minimize, close and raise any app's windows;
// a Wayland client cannot. Launcher pads ask through this session-bus service.
import Clutter from 'gi://Clutter';
import GLib from 'gi://GLib';
import Gio from 'gi://Gio';
import Meta from 'gi://Meta';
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
    <method name="CapsLock">
      <arg type="b" direction="out" name="enabled"/>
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
    <method name="CatchKeys">
      <arg type="au" direction="in" name="keys"/>
      <arg type="s" direction="in" name="socket"/>
      <arg type="au" direction="out" name="caught"/>
    </method>
    <method name="Apply">
      <arg type="s" direction="in" name="app"/>
      <arg type="s" direction="in" name="action"/>
      <arg type="u" direction="out" name="windows"/>
    </method>
  </interface>
</node>`;

// v7.9 ticket 333: modifiers, lock keys, Esc, Tab, Enter and the arrows are never caught,
// whoever asks (VibeConsole's `unpickable`).
const NEVER = [1, 15, 28, 29, 42, 54, 56, 58, 69, 70, 96, 97, 100, 103, 105, 106, 108, 125, 126];

// v7.9 ticket 333: the keys picked on the user's own keyboard, caught for one VibeConsole
// session while its socket is open. Every other key, and a picked key with Ctrl, Shift, Alt or
// Super, types as usual. Nothing is caught in the overview or on the lock screen.
class PickedKeys {
    constructor(keys, path) {
        this._connection = new Gio.SocketClient().connect(new Gio.UnixSocketAddress({path}), null);
        this._socket = this._connection.get_socket();
        this._socket.set_blocking(false); // a stuck reader never blocks GNOME Shell
        this._keys = new Map();
        // TRIGGER_RELEASE keeps the release from the window too. Only presses are sent: GNOME
        // reports no release when Ctrl or Shift is down by then; VibeConsole asks the keyboard.
        const {IGNORE_AUTOREPEAT, TRIGGER_RELEASE} = Meta.KeyBindingFlags;
        for (const key of keys) {
            // X keycodes are Linux key codes plus 8; by keycode, Num Lock and the layout
            // don't matter. Mutter reads a keycode only with two or more hex digits.
            const action = global.display.grab_accelerator(
                `0x${(key + 8).toString(16).padStart(2, '0')}`,
                IGNORE_AUTOREPEAT | TRIGGER_RELEASE);
            if (action === Meta.KeyBindingAction.NONE)
                continue; // another shortcut has it
            this._keys.set(action, key);
            Main.wm.allowKeybinding(Meta.external_binding_name_for_action(action),
                Shell.ActionMode.NORMAL);
        }
        this._pressed = global.display.connect('accelerator-activated',
            (_display, action, device) => this._send(action, device));
        this._closed = new Gio.Cancellable();
        // VibeConsole never writes: anything read is its end closing, also when it crashes.
        this._connection.get_input_stream().read_bytes_async(1, GLib.PRIORITY_DEFAULT,
            this._closed, () => this.release());
    }

    get keys() {
        return [...this._keys.values()];
    }

    _send(action, device) {
        if (!this._keys.has(action))
            return;
        try {
            this._socket.send(new TextEncoder().encode(
                `${this._keys.get(action)} ${device?.get_device_node() ?? '-'}\n`), null);
        } catch {
            this.release();
        }
    }

    release() {
        if (!this._connection)
            return;
        global.display.disconnect(this._pressed);
        for (const action of this._keys.keys())
            global.display.ungrab_accelerator(action);
        this._closed.cancel();
        const connection = this._connection;
        this._connection = null;
        try {
            this._socket.close(); // now: a read that is still ending would hold up the stream's
            connection.close(null);
        } catch {}
    }
}

class Windows {
    constructor(version) {
        this._version = version;
        this._picked = null;
    }

    // v7.9 ticket 333: catches these keys (Linux key codes) until the caller's socket closes;
    // returns the ones caught. A new call replaces the last one: one VibeConsole runs at a time.
    CatchKeys(keys, socket) {
        const dir = GLib.build_filenamev([GLib.get_user_runtime_dir(), 'vibeconsole']);
        if (GLib.path_get_dirname(socket) !== dir)
            throw new Error(`not a VibeConsole socket: ${socket}`);
        if (keys.length > 100 || keys.some(key => key < 1 || key > 247))
            throw new Error('keys must be at most 100 Linux key codes from 1 to 247');
        if (keys.some(key => NEVER.includes(key)))
            throw new Error('modifiers, lock keys, Esc, Tab, Enter and the arrows are never caught');
        this.releaseKeys();
        this._picked = new PickedKeys(keys, socket);
        return this._picked.keys;
    }

    releaseKeys() {
        this._picked?.release();
        this._picked = null;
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

    CapsLock() {
        return Clutter.get_default_backend().get_default_seat().get_keymap().get_caps_lock_state();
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

    // minimize | close | restore | count; returns how many windows it saw.
    // count changes nothing: bring-to-front uses it when the app is already focused.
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
        else if (action !== 'restore' && action !== 'count')
            throw new Error(`unknown action ${action}`);
        return windows.length;
    }
}

export default class VibeConsoleWindows extends Extension {
    enable() {
        this._windows = new Windows(this.metadata.version ?? 0);
        this._object = Gio.DBusExportedObject.wrapJSObject(IFACE, this._windows);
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
        this._windows.releaseKeys();
        this._windows = null;
        Gio.bus_unown_name(this._owner);
        this._object.unexport();
        this._object = null;
    }
}
