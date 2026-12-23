// GNOME adapter: the only code that runs inside the shell, so it stays small.
// History, storage and UI all live in separate processes.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const DAEMON = ['dev.teslerkit.Daemon', '/dev/teslerkit/Daemon', 'dev.teslerkit.Daemon1'];
const RECORDER = ['dev.teslerkit.Recorder', '/dev/teslerkit/Recorder', 'dev.teslerkit.Recorder1'];
const PANEL_ID = 'dev.teslerkit.Panel';
const MAX_BYTES = 32 * 1024 * 1024;
const TEXT_TYPES = ['text/plain;charset=utf-8', 'UTF8_STRING', 'text/plain'];
const IMAGE_TYPES = ['image/png', 'image/jpeg', 'image/webp'];
// Password managers add this type to copies that must not be recorded.
const SECRET_TYPE = 'x-kde-passwordManagerHint';
const SAVED_COPY_US = 100 * 1000;
const PASTE_POLL_MS = 40;
const PASTE_TRIES = 25;
const TERMINALS = /terminal|console|ptyxis|kitty|alacritty|foot|wezterm|ghostty|konsole/i;

export default class TeslerKitExtension extends Extension {
    enable() {
        this._cancel = new Gio.Cancellable();
        this._windows = new Map();
        this._lastWasSecret = false;
        this._clearedAt = 0;

        this._selection = global.display.get_selection();
        this._ownerId = this._selection.connect('owner-changed', (_s, type, source) => {
            if (type === Meta.SelectionType.SELECTION_CLIPBOARD)
                this._onClipboard(source);
        });
        this._createdId = global.display.connect('window-created',
            (_d, window) => this._watchWindow(window));
        this._signalId = Gio.DBus.session.signal_subscribe(
            DAEMON[0], DAEMON[2], 'Activated', DAEMON[1], null,
            Gio.DBusSignalFlags.NONE,
            (_c, _s, _p, _i, _n, params) => {
                const [id, paste] = params.deepUnpack();
                this._restore(id, paste);
            });
        Main.wm.addKeybinding('toggle-panel', this.getSettings(),
            Meta.KeyBindingFlags.IGNORE_AUTOREPEAT,
            Shell.ActionMode.NORMAL | Shell.ActionMode.OVERVIEW,
            () => this._togglePanel());
        // The recorder holds this name exactly while it records.
        this._recorderId = Gio.bus_watch_name(Gio.BusType.SESSION, RECORDER[0],
            Gio.BusNameWatcherFlags.NONE,
            () => this._showIndicator(), () => this._hideIndicator());
    }

    disable() {
        Main.wm.removeKeybinding('toggle-panel');
        Gio.bus_unwatch_name(this._recorderId);
        this._hideIndicator();
        this._selection.disconnect(this._ownerId);
        global.display.disconnect(this._createdId);
        Gio.DBus.session.signal_unsubscribe(this._signalId);
        for (const [window, ids] of this._windows)
            ids.forEach(id => window.disconnect(id));
        this._windows.clear();
        if (this._pasteId)
            GLib.source_remove(this._pasteId);
        this._pasteId = 0;
        this._cancel.cancel();
        this._cancel = null;
        this._selection = null;
        this._keyboard = null;
    }

    _call(target, method, params, done) {
        Gio.DBus.session.call(...target, method, params, null,
            Gio.DBusCallFlags.NONE, 10000, this._cancel, (conn, res) => {
                try {
                    const reply = conn.call_finish(res);
                    done?.(reply);
                } catch (e) {
                    if (!e.matches?.(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED))
                        console.error(`TeslerKit: ${method}: ${e.message}`);
                }
            });
    }

    _togglePanel() {
        this._call([PANEL_ID, '/dev/teslerkit/Panel', 'org.freedesktop.Application'],
            'Activate', new GLib.Variant('(a{sv})', [{}]));
    }

    // A red timer in the top bar. Clicking it stops the recording.
    _showIndicator() {
        this._hideIndicator();
        const label = new St.Label({y_align: Clutter.ActorAlign.CENTER});
        const box = new St.BoxLayout({style: 'spacing: 6px;'});
        box.add_child(new St.Icon({icon_name: 'media-playback-stop-symbolic', icon_size: 14}));
        box.add_child(label);
        const button = new St.Button({
            child: box,
            can_focus: true,
            accessible_name: 'Stop recording',
            style: 'background-color: #c01c28; color: white; border-radius: 12px; padding: 0 10px; margin: 4px 0;',
        });
        button.connect('clicked', () => this._call(RECORDER, 'Stop', null));
        this._indicator = new PanelMenu.Button(0.5, 'TeslerKit recording', true);
        this._indicator.can_focus = false;
        this._indicator.add_child(button);
        Main.panel.addToStatusArea('teslerkit-recording', this._indicator);

        const started = GLib.get_monotonic_time();
        const update = () => {
            const s = Math.floor((GLib.get_monotonic_time() - started) / 1e6);
            const two = n => `${n}`.padStart(2, '0');
            const hours = Math.floor(s / 3600);
            label.text = `${hours ? `${hours}:` : ''}${two(Math.floor(s / 60) % 60)}:${two(s % 60)}`;
            return GLib.SOURCE_CONTINUE;
        };
        update();
        this._timerId = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 1, update);
    }

    _hideIndicator() {
        if (this._timerId)
            GLib.source_remove(this._timerId);
        this._timerId = 0;
        this._indicator?.destroy();
        this._indicator = null;
    }

    // When an app closes or drops its clipboard, GNOME at once offers a saved copy of the same
    // content, without the secret marker and with another app in focus. The original was already
    // stored or deliberately skipped, so the saved copy must never be stored.
    _onClipboard(source) {
        const now = GLib.get_monotonic_time();
        if (!source) {
            this._clearedAt = now;
            return;
        }
        const types = this._selection.get_mimetypes(Meta.SelectionType.SELECTION_CLIPBOARD);
        const fromShell = source instanceof Meta.SelectionSourceMemory;
        const hasText = TEXT_TYPES.some(t => types.includes(t));
        // A screenshot is never a saved password, so text decides.
        const isSaved = fromShell &&
            ((this._lastWasSecret && hasText) || now - this._clearedAt < SAVED_COPY_US);
        this._lastWasSecret = types.includes(SECRET_TYPE);
        // The only images GNOME itself copies are screenshots, also those taken with PrtSc.
        const isScreenshot = fromShell && !hasText && !this._restoring;
        if (!this._lastWasSecret && !isSaved)
            this._capture(types, isScreenshot);
    }

    _capture(types, isScreenshot) {
        const text = TEXT_TYPES.find(t => types.includes(t));
        const wanted = text ?? IMAGE_TYPES.find(t => types.includes(t));
        if (!wanted)
            return;
        const app = isScreenshot
            ? 'Screenshot' : global.display.focus_window?.get_wm_class() ?? '';
        St.Clipboard.get_default().get_content(St.ClipboardType.CLIPBOARD, wanted, (_c, bytes) => {
            const size = bytes?.get_size() ?? 0;
            if (!this._cancel || size === 0 || size > MAX_BYTES)
                return;
            const data = GLib.Variant.new_from_bytes(new GLib.VariantType('ay'), bytes, true);
            this._call(DAEMON, 'AddItem', GLib.Variant.new_tuple([
                GLib.Variant.new_string(text ? 'text/plain' : wanted),
                GLib.Variant.new_string(app), data]));
        });
    }

    _restore(id, paste) {
        this._call(DAEMON, 'GetItem', new GLib.Variant('(x)', [id]), reply => {
            const mime = reply.get_child_value(0).get_string()[0];
            const bytes = reply.get_child_value(1).get_data_as_bytes();
            const clipboard = St.Clipboard.get_default();
            this._restoring = true;
            if (mime.startsWith('text/') && mime !== 'text/uri-list')
                clipboard.set_text(St.ClipboardType.CLIPBOARD, new TextDecoder().decode(bytes.toArray()));
            else
                clipboard.set_content(St.ClipboardType.CLIPBOARD, mime, bytes);
            this._restoring = false;
            if (paste)
                this._paste();
        });
    }

    // Waits until the panel has gone and another window has focus, then presses the shortcut.
    _paste() {
        if (this._pasteId)
            GLib.source_remove(this._pasteId);
        let tries = 0, ready = null;
        this._pasteId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, PASTE_POLL_MS, () => {
            const window = global.display.focus_window;
            const wmClass = window?.get_wm_class() ?? '';
            // Focus has to hold for one more tick, so the app is ready to receive keys.
            if (!window || wmClass === PANEL_ID || window !== ready) {
                ready = window;
                if (++tries < PASTE_TRIES)
                    return GLib.SOURCE_CONTINUE;
                this._pasteId = 0;
                return GLib.SOURCE_REMOVE;
            }
            this._pasteId = 0;
            // GNOME 51 only has the first way, GNOME 46 only the second.
            const backend = global.stage.get_context?.().get_backend() ??
                Clutter.get_default_backend();
            this._keyboard ??= backend.get_default_seat()
                .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
            const keys = [Clutter.KEY_Control_L];
            if (TERMINALS.test(wmClass))
                keys.push(Clutter.KEY_Shift_L);
            keys.push(Clutter.KEY_v);
            let t = GLib.get_monotonic_time();
            for (const k of keys)
                this._keyboard.notify_keyval(t++, k, Clutter.KeyState.PRESSED);
            for (const k of keys.reverse())
                this._keyboard.notify_keyval(t++, k, Clutter.KeyState.RELEASED);
            return GLib.SOURCE_REMOVE;
        });
    }

    // Wayland apps cannot raise themselves, so the shell keeps the panel on top.
    _watchWindow(window) {
        const drop = () => {
            this._windows.get(window)?.forEach(id => window.disconnect(id));
            this._windows.delete(window);
        };
        const check = () => {
            const wmClass = window.get_wm_class();
            if (!wmClass)
                return;
            drop();
            if (wmClass !== PANEL_ID)
                return;
            window.make_above();
            window.stick();
            Main.activateWindow(window);
        };
        this._windows.set(window, [
            window.connect('notify::wm-class', check),
            window.connect('unmanaged', drop),
        ]);
        check();
    }
}
