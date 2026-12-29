package dev.zacharyernst.itinerary;

import android.Manifest;
import android.app.AlarmManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.os.Build;
import android.os.SystemClock;

import androidx.core.content.ContextCompat;

import com.getcapacitor.JSObject;
import com.getcapacitor.PermissionState;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;
import com.getcapacitor.annotation.Permission;
import com.getcapacitor.annotation.PermissionCallback;

/**
 * Native Capacitor plugin for Check-In Reminders inside the personal Android app
 * (where Android WebView lacks browser Web Push / PushManager). Uses AlarmManager
 * + NotificationCompat with zero Firebase dependency.
 */
@CapacitorPlugin(
    name = "ItineraryReminder",
    permissions = {
        @Permission(strings = { Manifest.permission.POST_NOTIFICATIONS }, alias = "notifications")
    }
)
public class ItineraryReminderPlugin extends Plugin {
    private static final long POLL_INTERVAL_MS = 5L * 60L * 1000L;
    private static final int ALARM_REQ_CODE = 44071;

    private PendingIntent alarmIntent(Context ctx) {
        Intent i = new Intent(ctx, ItineraryReminderReceiver.class);
        int flags = PendingIntent.FLAG_UPDATE_CURRENT;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            flags |= PendingIntent.FLAG_IMMUTABLE;
        }
        return PendingIntent.getBroadcast(ctx, ALARM_REQ_CODE, i, flags);
    }

    @PluginMethod
    public void getStatus(PluginCall call) {
        SharedPreferences prefs = getContext().getSharedPreferences(
            ItineraryReminderReceiver.PREFS_NAME, Context.MODE_PRIVATE
        );
        JSObject ret = new JSObject();
        ret.put("enabled", prefs.getBoolean(ItineraryReminderReceiver.KEY_ENABLED, false));
        ret.put("mode", "native_android");
        call.resolve(ret);
    }

    @PluginMethod
    public void enable(PluginCall call) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
            && ContextCompat.checkSelfPermission(getContext(), Manifest.permission.POST_NOTIFICATIONS)
                != PackageManager.PERMISSION_GRANTED) {
            requestPermissionForAlias("notifications", call, "onNotifPermResult");
            return;
        }
        finishEnable(call);
    }

    @PermissionCallback
    private void onNotifPermResult(PluginCall call) {
        if (getPermissionState("notifications") != PermissionState.GRANTED) {
            call.reject("Android notification permission was denied.");
            return;
        }
        finishEnable(call);
    }

    private void finishEnable(PluginCall call) {
        Context ctx = getContext().getApplicationContext();
        String apiBase = call.getString("apiBase", "https://itinerary.zacharyernst.dev");
        String token = call.getString("token", "");

        SharedPreferences prefs = ctx.getSharedPreferences(
            ItineraryReminderReceiver.PREFS_NAME, Context.MODE_PRIVATE
        );
        prefs.edit()
            .putBoolean(ItineraryReminderReceiver.KEY_ENABLED, true)
            .putString(ItineraryReminderReceiver.KEY_API_BASE, apiBase)
            .putString(ItineraryReminderReceiver.KEY_TOKEN, token)
            .apply();

        ItineraryReminderReceiver.ensureChannel(ctx);
        AlarmManager am = (AlarmManager) ctx.getSystemService(Context.ALARM_SERVICE);
        if (am != null) {
            am.setInexactRepeating(
                AlarmManager.ELAPSED_REALTIME_WAKEUP,
                SystemClock.elapsedRealtime() + POLL_INTERVAL_MS,
                POLL_INTERVAL_MS,
                alarmIntent(ctx)
            );
        }
        // Seed last_seen_id immediately on a background thread so existing history isn't re-notified.
        new Thread(() -> ItineraryReminderReceiver.pollOnce(ctx, true)).start();

        JSObject ret = new JSObject();
        ret.put("enabled", true);
        ret.put("mode", "native_android");
        call.resolve(ret);
    }

    @PluginMethod
    public void disable(PluginCall call) {
        Context ctx = getContext().getApplicationContext();
        SharedPreferences prefs = ctx.getSharedPreferences(
            ItineraryReminderReceiver.PREFS_NAME, Context.MODE_PRIVATE
        );
        prefs.edit().putBoolean(ItineraryReminderReceiver.KEY_ENABLED, false).apply();

        AlarmManager am = (AlarmManager) ctx.getSystemService(Context.ALARM_SERVICE);
        if (am != null) {
            am.cancel(alarmIntent(ctx));
        }

        JSObject ret = new JSObject();
        ret.put("enabled", false);
        call.resolve(ret);
    }
}
