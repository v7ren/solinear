package com.solinear.client.solclient;

import android.app.Activity;
import android.content.Intent;
import android.content.SharedPreferences;
import android.os.Build;
import android.os.Bundle;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.widget.ArrayAdapter;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.Switch;
import android.widget.TextView;
import java.security.SecureRandom;
import java.util.ArrayList;
import java.util.Locale;
import java.util.List;

/** The start screen: host, Pair, the app list, and the two switches. */
public class MainActivity extends Activity {
    private EditText host;
    private TextView message;
    private Switch sendInput, sound;
    private ListView list;
    private final List<String> titles = new ArrayList<>();
    private final List<Long> ids = new ArrayList<>();
    private SharedPreferences prefs;

    @Override
    protected void onCreate(Bundle b) {
        super.onCreate(b);
        prefs = getSharedPreferences("solclient", MODE_PRIVATE);
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        int pad = (int) (16 * getResources().getDisplayMetrics().density);
        root.setPadding(pad, pad * 2, pad, pad);

        host = new EditText(this);
        host.setHint("Host address, optionally :port");
        host.setSingleLine(true);
        host.setText(prefs.getString("host", ""));
        root.addView(host);

        LinearLayout row = new LinearLayout(this);
        Button pair = new Button(this);
        pair.setText("Pair");
        pair.setOnClickListener(v -> pair());
        Button apps = new Button(this);
        apps.setText("Show apps");
        apps.setOnClickListener(v -> loadApps());
        row.addView(pair);
        row.addView(apps);
        root.addView(row);

        message = new TextView(this);
        message.setText("Not paired yet? Press Pair, then type the PIN shown here on the host.");
        root.addView(message);

        sendInput = new Switch(this);
        sendInput.setText("Send my input");
        sendInput.setChecked(false);
        root.addView(sendInput);
        sound = new Switch(this);
        sound.setText("Sound");
        sound.setChecked(prefs.getBoolean("sound", false));
        root.addView(sound);

        list = new ListView(this);
        list.setOnItemClickListener((p, v, i, id) -> play(ids.get(i)));
        root.addView(list, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));
        if (Build.VERSION.SDK_INT >= 30) {
            // Target 36 draws edge to edge: keep the screen's content out from under the system bars and the camera cutout.
            root.setOnApplyWindowInsetsListener((v, ins) -> {
                android.graphics.Insets i = ins.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
                v.setPadding(pad + i.left, pad + i.top, pad + i.right, pad + i.bottom);
                return WindowInsets.CONSUMED;
            });
        } else {
            root.setFitsSystemWindows(true);
        }
        setContentView(root);
    }

    private String hostText() {
        String h = host.getText().toString().trim();
        prefs.edit().putString("host", h).putBoolean("sound", sound.isChecked()).apply();
        return h;
    }

    private void say(String s) {
        runOnUiThread(() -> message.setText(Native.friendly(s)));
    }

    private void pair() {
        String h = hostText();
        if (h.isEmpty()) {
            say("Type the host address first.");
            return;
        }
        String pin = String.format(Locale.ROOT, "%04d", new SecureRandom().nextInt(10000));
        say("Type " + pin + " on the host (its web page, Pin tab). Waiting...");
        String dir = getFilesDir().getPath();
        new Thread(() -> {
            String r = Native.pair(dir, h, pin);
            say(r.startsWith("ok") ? "Paired. " + r.substring(3) + " Now press Show apps." : r);
        }).start();
    }

    private void loadApps() {
        String h = hostText();
        if (h.isEmpty()) {
            say("Type the host address first.");
            return;
        }
        say("Asking the host...");
        String dir = getFilesDir().getPath();
        new Thread(() -> {
            try {
                String r = Native.apps(dir, h);
                if (r.startsWith("error")) {
                    say(r);
                    return;
                }
                List<String> newTitles = new ArrayList<>();
                List<Long> newIds = new ArrayList<>();
                for (String line : r.split("\n")) {
                    String[] p = line.split("\t", 2);
                    try {
                        if (p.length == 2) {
                            long id = Long.parseLong(p[0].trim());
                            newIds.add(id);
                            newTitles.add(p[1]);
                        }
                    } catch (NumberFormatException skip) {
                        // a line we cannot read is left out
                    }
                }
                runOnUiThread(() -> {
                    ids.clear();
                    ids.addAll(newIds);
                    titles.clear();
                    titles.addAll(newTitles);
                    list.setAdapter(new ArrayAdapter<>(this, android.R.layout.simple_list_item_1, new ArrayList<>(newTitles)));
                    message.setText(newTitles.isEmpty() ? "The host has no apps." : "Tap an app to play.");
                });
            } catch (RuntimeException e) {
                say("error: " + e);
            }
        }).start();
    }

    private void play(long app) {
        Intent i = new Intent(this, StreamActivity.class);
        i.putExtra("host", hostText());
        i.putExtra("app", app);
        i.putExtra("input", sendInput.isChecked());
        i.putExtra("sound", sound.isChecked());
        startActivity(i);
    }
}
