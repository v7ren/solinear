package com.solinear.client.solclient;

import android.app.Activity;
import android.hardware.Sensor;
import android.hardware.input.InputManager;
import android.hardware.SensorEvent;
import android.hardware.SensorEventListener;
import android.hardware.SensorManager;
import android.media.MediaCodecList;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.view.Gravity;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.widget.FrameLayout;
import android.widget.TextView;

/** The stream: a full-screen SurfaceView at the picture's shape, immersive, screen kept on. Back leaves. */
public class StreamActivity extends Activity implements SurfaceHolder.Callback, SensorEventListener, InputManager.InputDeviceListener {
    private static final int WIDTH = 1920, HEIGHT = 1080, FPS = 60;
    private final Handler ui = new Handler(Looper.getMainLooper());
    private SurfaceView video;
    private TextView info;
    private boolean sendInput, started, left;
    private SensorManager sensors;

    @Override
    protected void onCreate(Bundle b) {
        super.onCreate(b);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        sendInput = getIntent().getBooleanExtra("input", false);
        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(0xFF000000);
        video = new SurfaceView(this);
        video.getHolder().addCallback(this);
        root.addView(video, new FrameLayout.LayoutParams(WIDTH, HEIGHT, Gravity.CENTER));
        // The view has the picture's shape, so the picture fills it and touch positions over it are positions over the picture.
        root.addOnLayoutChangeListener((v, l, t, r, bt, ol, ot, or, ob) -> {
            int w = r - l, h = bt - t;
            int vw = Math.min(w, h * WIDTH / HEIGHT), vh = vw * HEIGHT / WIDTH;
            FrameLayout.LayoutParams p = (FrameLayout.LayoutParams) video.getLayoutParams();
            if (p.width != vw || p.height != vh) {
                p.width = vw;
                p.height = vh;
                video.post(video::requestLayout);
            }
        });
        info = new TextView(this);
        info.setTextColor(0xFFFFFFFF);
        info.setTextSize(11);
        info.setShadowLayer(3, 0, 0, 0xFF000000);
        root.addView(info, new FrameLayout.LayoutParams(-2, -2, Gravity.TOP | Gravity.START));
        setContentView(root);
        if (sendInput) {
            video.setOnTouchListener((v, e) -> touch(e));
            sensors = (SensorManager) getSystemService(SENSOR_SERVICE);
        }
    }

    @Override
    public void onWindowFocusChanged(boolean focus) {
        super.onWindowFocusChanged(focus);
        if (focus) {
            if (Build.VERSION.SDK_INT >= 30) {
                WindowInsetsController c = getWindow().getInsetsController();
                if (c != null) {
                    c.hide(WindowInsets.Type.systemBars());
                    c.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                }
            } else {
                getWindow().getDecorView().setSystemUiVisibility(View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY | View.SYSTEM_UI_FLAG_FULLSCREEN
                        | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION | View.SYSTEM_UI_FLAG_LAYOUT_STABLE | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION);
            }
        }
    }

    /** HEVC only when a hardware decoder exists: a software one cannot keep up and would hide the problem. */
    private static boolean hasHevcDecoder() {
        for (android.media.MediaCodecInfo i : new MediaCodecList(MediaCodecList.REGULAR_CODECS).getCodecInfos()) {
            if (i.isEncoder()) continue;
            boolean hardware = Build.VERSION.SDK_INT >= 29 ? i.isHardwareAccelerated()
                    : !i.getName().toLowerCase(java.util.Locale.ROOT).startsWith("c2.android.") && !i.getName().toLowerCase(java.util.Locale.ROOT).startsWith("omx.google.");
            if (!hardware) continue;
            for (String t : i.getSupportedTypes()) {
                if (t.equalsIgnoreCase("video/hevc")) return true;
            }
        }
        return false;
    }

    @Override
    public void surfaceCreated(SurfaceHolder h) {
        if (started) return;
        started = true;
        String options = "input=" + (sendInput ? 1 : 0) + ";sound=" + (getIntent().getBooleanExtra("sound", false) ? 1 : 0)
                + ";w=" + WIDTH + ";h=" + HEIGHT + ";fps=" + FPS + ";hevc=" + (hasHevcDecoder() ? 1 : 0)
                + ";rotation=" + getWindowManager().getDefaultDisplay().getRotation();
        String host = getIntent().getStringExtra("host"), dir = getFilesDir().getPath();
        long app = getIntent().getLongExtra("app", 0);
        Surface s = h.getSurface();
        Native.STREAM.execute(() -> {
            String r = Native.start(s, dir, host, app, options);
            // Polling starts only once the new stream's status is "starting": an "ended" left by the last stream can never close this one.
            ui.post(r.isEmpty() ? poll : () -> fail(r));
        });
        if (sendInput) {
            ((InputManager) getSystemService(INPUT_SERVICE)).registerInputDeviceListener(this, ui);
        }
        if (sendInput && sensors != null) {
            for (int type : new int[] {Sensor.TYPE_ACCELEROMETER, Sensor.TYPE_GYROSCOPE}) {
                Sensor sensor = sensors.getDefaultSensor(type);
                if (sensor != null) sensors.registerListener(this, sensor, SensorManager.SENSOR_DELAY_GAME);
            }
        }
    }

    private final Runnable poll = new Runnable() {
        @Override
        public void run() {
            if (left) return;
            String st = Native.status();
            if (st.startsWith("error")) {
                fail(st);
                return;
            }
            if (st.equals("ended")) {
                finish();
                return;
            }
            info.setText(st.equals("playing") ? Native.stats() : st);
            ui.postDelayed(this, 500);
        }
    };

    private void fail(String why) {
        if (left) return;
        android.widget.Toast.makeText(this, Native.friendly(why), android.widget.Toast.LENGTH_LONG).show();
        finish();
    }

    @Override public void surfaceChanged(SurfaceHolder h, int f, int w, int hh) {}

    @Override public void surfaceDestroyed(SurfaceHolder h) {
        leave();
    }

    @Override public void onInputDeviceAdded(int id) {}
    @Override public void onInputDeviceChanged(int id) {}

    @Override
    public void onInputDeviceRemoved(int id) {
        Native.padGone(id);
    }

    @Override
    protected void onPause() {
        super.onPause();
        if (sendInput && started) Native.release();
    }

    @Override
    protected void onStop() {
        super.onStop();
        leave();
        finish();
    }

    /** Stops the stream (off the UI thread: the host's app is quit on the way out). The Surface stays referenced by the native window until then. */
    private void leave() {
        if (left) return;
        left = true;
        if (sensors != null) sensors.unregisterListener(this);
        if (sendInput) ((InputManager) getSystemService(INPUT_SERVICE)).unregisterInputDeviceListener(this);
        Native.STREAM.execute(Native::stop);
    }

    @Override
    public boolean onKeyDown(int code, KeyEvent e) {
        if (code == KeyEvent.KEYCODE_BACK) return super.onKeyDown(code, e); // back leaves
        if (sendInput && !e.isSystem()) {
            Native.key(e.getDeviceId(), code, true, fromPad(e));
            return true;
        }
        return super.onKeyDown(code, e);
    }

    @Override
    public boolean onKeyUp(int code, KeyEvent e) {
        if (code == KeyEvent.KEYCODE_BACK) return super.onKeyUp(code, e);
        if (sendInput && !e.isSystem()) {
            Native.key(e.getDeviceId(), code, false, fromPad(e));
            return true;
        }
        return super.onKeyUp(code, e);
    }

    private static boolean fromPad(KeyEvent e) {
        int src = e.getSource();
        return (src & InputDevice.SOURCE_GAMEPAD) == InputDevice.SOURCE_GAMEPAD || (src & InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK;
    }

    private boolean touch(MotionEvent e) {
        int w = video.getWidth(), h = video.getHeight();
        int a = e.getActionMasked(), idx = e.getActionIndex();
        switch (a) {
            case MotionEvent.ACTION_DOWN:
            case MotionEvent.ACTION_POINTER_DOWN:
                Native.touch(e.getPointerId(idx), 0, e.getX(idx), e.getY(idx), e.getPressure(idx), w, h);
                break;
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_POINTER_UP:
                Native.touch(e.getPointerId(idx), 1, e.getX(idx), e.getY(idx), e.getPressure(idx), w, h);
                break;
            case MotionEvent.ACTION_MOVE:
                for (int i = 0; i < e.getPointerCount(); i++) {
                    Native.touch(e.getPointerId(i), 2, e.getX(i), e.getY(i), e.getPressure(i), w, h);
                }
                break;
            case MotionEvent.ACTION_CANCEL:
                Native.touch(0, 3, 0, 0, 0, w, h);
                break;
            default:
                return false;
        }
        return true;
    }

    private static float axis(MotionEvent e, InputDevice d, int axis) {
        InputDevice.MotionRange r = d.getMotionRange(axis, e.getSource());
        if (r == null) return 0;
        float v = e.getAxisValue(axis);
        return Math.abs(v) <= r.getFlat() ? 0 : v;
    }

    @Override
    public boolean onGenericMotionEvent(MotionEvent e) {
        int src = e.getSource();
        if (!sendInput || (src & InputDevice.SOURCE_JOYSTICK) != InputDevice.SOURCE_JOYSTICK || e.getActionMasked() != MotionEvent.ACTION_MOVE) {
            return super.onGenericMotionEvent(e);
        }
        InputDevice d = e.getDevice();
        if (d == null) return false;
        // Right stick: RX/RY when the pad has them, else Z/RZ. Triggers: LTRIGGER/RTRIGGER, else BRAKE/GAS.
        boolean rxy = d.getMotionRange(MotionEvent.AXIS_RX, src) != null;
        boolean trig = d.getMotionRange(MotionEvent.AXIS_LTRIGGER, src) != null;
        float lt = trig ? axis(e, d, MotionEvent.AXIS_LTRIGGER) : axis(e, d, MotionEvent.AXIS_BRAKE);
        float rt = trig ? axis(e, d, MotionEvent.AXIS_RTRIGGER) : axis(e, d, MotionEvent.AXIS_GAS);
        Native.axes(e.getDeviceId(), axis(e, d, MotionEvent.AXIS_X), axis(e, d, MotionEvent.AXIS_Y),
                axis(e, d, rxy ? MotionEvent.AXIS_RX : MotionEvent.AXIS_Z), axis(e, d, rxy ? MotionEvent.AXIS_RY : MotionEvent.AXIS_RZ),
                lt, rt, e.getAxisValue(MotionEvent.AXIS_HAT_X), e.getAxisValue(MotionEvent.AXIS_HAT_Y));
        return true;
    }

    @Override
    public void onSensorChanged(SensorEvent e) {
        Native.motion(e.sensor.getType() == Sensor.TYPE_ACCELEROMETER ? 1 : 2, e.values[0], e.values[1], e.values[2]);
    }

    @Override public void onAccuracyChanged(Sensor s, int a) {}
}
