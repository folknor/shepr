// Installed only into the preview's disposable GNOME home.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const wait = ms => new Promise(resolve => GLib.timeout_add(0, ms, () => {
    resolve();
    return false;
}));

export default class Preview {
    enable() {
        this.test().catch(error => console.error(error));
    }
    disable() {}

    async test() {
        const seat = global.stage.context.get_backend().get_default_seat();
        const keyboard = seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
        const mouse = seat.create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
        const key = (code, state) => keyboard.notify_key(GLib.get_monotonic_time(), code, state);
        const tap = code => { key(code, 1); key(code, 0); };
        const move = async (x, y) => {
            mouse.notify_absolute_motion(GLib.get_monotonic_time(), x, y);
            await wait(120);
        };
        const button = (state, code = 1) => mouse.notify_button(GLib.get_monotonic_time(), code, state);
        const click = async (x, y, code = 1) => {
            await move(x, y);
            button(1, code);
            await wait(50);
            button(0, code);
            await wait(220);
        };
        const drag = async (x, y, dx, dy) => {
            await move(x, y);
            button(1);
            await wait(100);
            await move(x + dx / 2, y + dy / 2);
            await move(x + dx, y + dy);
            button(0);
            await wait(350);
        };
        const file = name => Gio.File.new_for_path(GLib.get_home_dir() + '/' + name);
        const rect = () => {
            const w = global.display.focus_window;
            if (w?.title !== 'shepr')
                throw Error('shepr lost focus');
            return w.get_frame_rect();
        };
        const snap = async name => {
            await wait(400);
            const r = rect();
            console.log(name, r.x, r.y, r.width, r.height);
            const home = GLib.get_home_dir();
            const shot = Gio.Subprocess.new([home + '/shepr-gui', 'shot', '--output',
                home + '/' + name + '.png'], Gio.SubprocessFlags.NONE);
            await new Promise((resolve, reject) => {
                shot.wait_check_async(null, (process, result) => {
                    try {
                        resolve(process.wait_check_finish(result));
                    } catch (error) {
                        reject(error);
                    }
                });
            });
            return r;
        };
        await wait(1500);
        Main.overview.hide();
        await move(600, 500);
        while (!file('started').query_exists(null))
            await wait(100);
        await wait(1800);
        Main.overview.hide();
        const r = await snap('first');
        await click(r.x + r.width - 80, r.y + 54);
        await snap('commands');
        tap(1);
        await wait(350);
        tap(27); tap(18); // Norwegian dead diaeresis and e
        tap(40); tap(39); tap(26); // ae, oslash and aring
        key(42, 1); tap(40); tap(39); tap(26); key(42, 0);
        key(100, 1); tap(3); tap(8); key(100, 0); // AltGr at sign and brace
        await snap('pane');
        await click(r.x + 60, r.y + 54);
        await snap('caret');
        await click(r.x + 480, r.y + r.height - 65);
        tap(30); tap(48); tap(27); tap(18); tap(15); tap(46);
        await snap('draft');
        tap(1);
        await wait(400);
        key(29, 1); key(42, 1); tap(50); key(42, 0); key(29, 0);
        await wait(250);
        tap(32);
        await snap('shortcut');
        const window = global.display.focus_window;
        window.make_fullscreen();
        await snap('wayland-full');
        window.unmake_fullscreen();
        await snap('wayland-restored');
        await drag(r.x + 400, r.y + 18, -60, -40);
        const moved = await snap('moved');
        if (moved.x === r.x)
            throw Error('move failed');
        await drag(moved.x + moved.width - 3, moved.y + moved.height - 3, 80, 50);
        const resized = await snap('resized');
        if (resized.width <= moved.width || resized.height <= moved.height)
            throw Error('resize failed');
        await click(resized.x + 420, resized.y + 18, 3);
        await snap('menu');
        tap(1);
        await wait(300);
        await move(resized.x + 400, resized.y + 18);
        button(1); await wait(40); button(0); await wait(80);
        button(1); await wait(40); button(0);
        const max = await snap('maximized');
        if (max.width !== global.stage.width)
            throw Error('maximize failed');
        key(125, 1); tap(105); key(125, 0);
        const tile = await snap('tiled');
        if (tile.width * 2 !== max.width || tile.height !== max.height)
            throw Error('tile failed');
        key(29, 1); key(42, 1); tap(37); key(42, 0); key(29, 0); // Meters
        await wait(3500);
        await snap('meters');
        file('done').create(0, null).close(null);
        await click(tile.x + tile.width - 18, tile.y + 14);
    }
}
