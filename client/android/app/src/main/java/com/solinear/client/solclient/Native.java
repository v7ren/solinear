package com.solinear.client.solclient;

import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** The Rust library's functions. Text answers start with "ok" or "error: ". Calls that wait on the network belong on a background thread. */
final class Native {
    static {
        System.loadLibrary("solclient");
    }

    /** Starting and stopping a stream happen one after the other on this thread, never on the UI thread. */
    static final ExecutorService STREAM = Executors.newSingleThreadExecutor();

    static native String pair(String dir, String host, String pin);
    static native String apps(String dir, String host);
    /** "" when the stream thread started; then poll status(). */
    static native String start(android.view.Surface surface, String dir, String host, long app, String options);
    static native void stop();
    /** "starting", "playing", "ended" or "error: ...". */
    static native String status();
    static native String stats();
    /** fromPad: the event's source is a gamepad or joystick. */
    static native void key(int device, int code, boolean down, boolean fromPad);
    /** The app goes to the background: whatever the host still holds is let go. */
    static native void release();
    /** action 0 down, 1 up, 2 move, 3 cancel; x and y in pixels of the video view. */
    static native void touch(int id, int action, float x, float y, float pressure, int w, int h);
    static native void axes(int device, float lx, float ly, float rx, float ry, float lt, float rt, float hatX, float hatY);
    static native void padGone(int device);
    /** sensor 1 accelerometer (m/s^2), 2 gyroscope (rad/s). */
    static native void motion(int sensor, float x, float y, float z);

    /** Phone wording for the library's messages (they were written for the command line). */
    static String friendly(String s) {
        return s.replace("run solclient pair", "press Pair on the start screen");
    }

    private Native() {}
}
