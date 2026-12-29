package dev.zacharyernst.itinerary;

import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.provider.OpenableColumns;
import android.util.Base64;

import com.getcapacitor.BridgeActivity;

import java.io.ByteArrayOutputStream;
import java.io.InputStream;

public class MainActivity extends BridgeActivity {
    private static final int MAX_PASS_BYTES = 6 * 1024 * 1024;

    @Override
    public void onCreate(Bundle savedInstanceState) {
        registerPlugin(ItineraryPassPlugin.class);
        registerPlugin(ItineraryReminderPlugin.class);
        super.onCreate(savedInstanceState);
        handleShareIntent(getIntent());
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        handleShareIntent(intent);
    }

    private void handleShareIntent(Intent intent) {
        if (intent == null || !Intent.ACTION_SEND.equals(intent.getAction())) {
            return;
        }
        Uri uri = intent.getParcelableExtra(Intent.EXTRA_STREAM);
        if (uri == null) {
            return;
        }
        try (InputStream is = getContentResolver().openInputStream(uri)) {
            if (is == null) return;
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buf = new byte[16384];
            int total = 0;
            int n;
            while ((n = is.read(buf)) > 0) {
                total += n;
                if (total > MAX_PASS_BYTES) return;
                out.write(buf, 0, n);
            }
            String mime = getContentResolver().getType(uri);
            if (mime == null || mime.isEmpty()) mime = "application/octet-stream";
            String b64 = Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP);
            String filename = resolveFilename(uri, mime);
            ItineraryPassPlugin.storeSharedPass("data:" + mime + ";base64," + b64, filename);
            if (getBridge() != null && getBridge().getWebView() != null) {
                getBridge().getWebView().post(() ->
                    getBridge().getWebView().evaluateJavascript(
                        "if (window.location.pathname !== '/admin') { window.location.assign('/admin'); } else { window.location.reload(); }",
                        null
                    )
                );
            }
        } catch (Exception ignored) {
        }
    }

    private String resolveFilename(Uri uri, String mime) {
        try (Cursor c = getContentResolver().query(uri, null, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                int idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (idx >= 0) {
                    String name = c.getString(idx);
                    if (name != null && !name.trim().isEmpty()) return name.trim();
                }
            }
        } catch (Exception ignored) {
        }
        if (mime.contains("pdf")) return "shared-ticket.pdf";
        if (mime.contains("pkpass")) return "shared-pass.pkpass";
        if (mime.contains("png")) return "shared-pass.png";
        return "shared-pass.jpg";
    }
}
