package dev.zacharyernst.itinerary;

import android.os.Build;
import android.view.Window;
import android.view.WindowManager;

import com.getcapacitor.JSObject;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;

/**
 * Native Capacitor plugin for the Private Admin Boarding Pass & Ticket Vault:
 * - setMaxBrightness({ enabled }): cranks screen brightness to 100% and allows
 *   display over the lock screen while a boarding pass is open, restoring normal
 *   system brightness on close.
 * - getPendingSharedPass(): hands off any screenshot, PDF, or .pkpass shared to
 *   "Zach's Itinerary" via Android's Share Sheet (ACTION_SEND).
 */
@CapacitorPlugin(name = "ItineraryPass")
public class ItineraryPassPlugin extends Plugin {
    static volatile String pendingBase64 = null;
    static volatile String pendingFilename = null;

    static void storeSharedPass(String dataUrl, String filename) {
        pendingBase64 = dataUrl;
        pendingFilename = filename;
    }

    @PluginMethod
    public void setMaxBrightness(PluginCall call) {
        final boolean enabled = Boolean.TRUE.equals(call.getBoolean("enabled", false));
        if (getActivity() == null) {
            call.resolve();
            return;
        }
        getActivity().runOnUiThread(() -> {
            Window window = getActivity().getWindow();
            if (window != null) {
                WindowManager.LayoutParams lp = window.getAttributes();
                lp.screenBrightness = enabled ? 1.0f : WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE;
                window.setAttributes(lp);
                if (enabled) {
                    window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                } else {
                    window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                }
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1) {
                getActivity().setShowWhenLocked(enabled);
            }
            call.resolve();
        });
    }

    @PluginMethod
    public void getPendingSharedPass(PluginCall call) {
        JSObject ret = new JSObject();
        if (pendingBase64 != null) {
            ret.put("file_base64", pendingBase64);
            ret.put("filename", pendingFilename != null ? pendingFilename : "shared-pass.png");
            pendingBase64 = null;
            pendingFilename = null;
        }
        call.resolve(ret);
    }
}
