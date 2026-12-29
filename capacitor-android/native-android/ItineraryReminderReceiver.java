package dev.zacharyernst.itinerary;

import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.os.Build;

import androidx.core.app.NotificationCompat;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;

/**
 * Lightweight background receiver triggered every 5 minutes by AlarmManager when
 * native Android Check-In Reminders are enabled. Polls /api/admin/push-history
 * and fires native high-priority Android notifications for any unseen check-in
 * reminder, family reply, or auto-attached boarding pass notice.
 */
public class ItineraryReminderReceiver extends BroadcastReceiver {
    public static final String PREFS_NAME = "itinerary_reminders";
    public static final String KEY_ENABLED = "enabled";
    public static final String KEY_API_BASE = "api_base";
    public static final String KEY_TOKEN = "auth_token";
    public static final String KEY_LAST_ID = "last_seen_id";
    public static final String CHANNEL_ID = "itinerary_checkin_reminders";

    @Override
    public void onReceive(Context context, Intent intent) {
        final PendingResult pending = goAsync();
        final Context appCtx = context.getApplicationContext();
        new Thread(() -> {
            try {
                pollOnce(appCtx, false);
            } finally {
                pending.finish();
            }
        }).start();
    }

    public static void ensureChannel(Context context) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            NotificationManager nm = context.getSystemService(NotificationManager.class);
            if (nm == null) return;
            NotificationChannel ch = new NotificationChannel(
                CHANNEL_ID,
                "Check-In Reminders & Replies",
                NotificationManager.IMPORTANCE_HIGH
            );
            ch.setDescription("Traveler check-in reminders, family replies, and boarding pass alerts");
            nm.createNotificationChannel(ch);
        }
    }

    public static void pollOnce(Context context, boolean seedOnly) {
        SharedPreferences prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE);
        if (!prefs.getBoolean(KEY_ENABLED, false)) return;

        String apiBase = prefs.getString(KEY_API_BASE, "");
        String token = prefs.getString(KEY_TOKEN, "");
        if (apiBase == null || apiBase.trim().isEmpty()) return;

        String base = apiBase.trim().replaceAll("/+$", "");
        HttpURLConnection conn = null;
        try {
            URL url = new URL(base + "/api/admin/push-history");
            conn = (HttpURLConnection) url.openConnection();
            conn.setRequestMethod("GET");
            conn.setConnectTimeout(10000);
            conn.setReadTimeout(10000);
            conn.setRequestProperty("Accept", "application/json");
            if (token != null && !token.trim().isEmpty()) {
                conn.setRequestProperty("Authorization", "Bearer " + token.trim());
            }
            if (conn.getResponseCode() != 200) return;

            StringBuilder sb = new StringBuilder();
            try (BufferedReader br = new BufferedReader(
                new InputStreamReader(conn.getInputStream(), StandardCharsets.UTF_8)
            )) {
                String line;
                while ((line = br.readLine()) != null) {
                    sb.append(line);
                }
            }
            JSONArray arr = new JSONArray(sb.toString());
            if (arr.length() == 0) return;

            String newestId = arr.getJSONObject(0).optString("id", "");
            if (newestId.isEmpty()) return;

            String lastSeenId = prefs.getString(KEY_LAST_ID, "");
            if (seedOnly || lastSeenId == null || lastSeenId.isEmpty()) {
                prefs.edit().putString(KEY_LAST_ID, newestId).apply();
                return;
            }
            if (newestId.equals(lastSeenId)) return;

            List<JSONObject> unseen = new ArrayList<>();
            for (int i = 0; i < arr.length() && unseen.size() < 4; i++) {
                JSONObject item = arr.getJSONObject(i);
                if (lastSeenId.equals(item.optString("id", ""))) break;
                unseen.add(item);
            }
            prefs.edit().putString(KEY_LAST_ID, newestId).apply();

            ensureChannel(context);
            NotificationManager nm = (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
            if (nm == null) return;

            // Show oldest unseen first so the newest lands on top.
            for (int i = unseen.size() - 1; i >= 0; i--) {
                JSONObject item = unseen.get(i);
                String id = item.optString("id", String.valueOf(System.currentTimeMillis()));
                String title = item.optString("title", "Check-In Reminder");
                String body = item.optString("body", "Time to check in on your itinerary.");

                Intent openIntent = new Intent(context, MainActivity.class);
                openIntent.setFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TOP);
                int piFlags = PendingIntent.FLAG_UPDATE_CURRENT;
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
                    piFlags |= PendingIntent.FLAG_IMMUTABLE;
                }
                PendingIntent contentPi = PendingIntent.getActivity(context, id.hashCode(), openIntent, piFlags);

                NotificationCompat.Builder builder = new NotificationCompat.Builder(context, CHANNEL_ID)
                    .setSmallIcon(R.mipmap.ic_launcher)
                    .setContentTitle(title)
                    .setContentText(body)
                    .setStyle(new NotificationCompat.BigTextStyle().bigText(body))
                    .setPriority(NotificationCompat.PRIORITY_HIGH)
                    .setAutoCancel(true)
                    .setContentIntent(contentPi);

                nm.notify(id.hashCode(), builder.build());
            }
        } catch (Exception ignored) {
        } finally {
            if (conn != null) conn.disconnect();
        }
    }
}
