package com.rscode.android;

import android.app.Activity;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.util.Log;
import android.widget.Toast;

import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.List;

/**
 * SAF document picker for File > Open / Save As.
 *
 * The Rust side receives ordinary filesystem paths. Android documents are
 * copied into this app's cache directory so the paths stay valid for the
 * lifetime of the process; SAF permissions are taken persistently when the
 * provider allows it. Returning to the caller is always done through
 * GpuiBridge.fileResult, including on cancel (an empty array).
 */
public class FilePickerActivity extends Activity {
    private static final String TAG = "FilePicker";
    private static final int PICK = 1001;

    private int requestCode;
    private boolean multiple;
    private boolean forSave;
    private Uri saveUri;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        Intent fromNative = getIntent();
        requestCode = fromNative.getIntExtra("requestCode", 0);
        boolean directory = fromNative.getBooleanExtra("directory", false);
        multiple = fromNative.getBooleanExtra("multiple", false);
        forSave = fromNative.getBooleanExtra("forSave", false);
        String suggestedName = fromNative.getStringExtra("suggestedName");

        Intent intent;
        if (forSave) {
            // ACTION_CREATE_DOCUMENT returns an empty document we stage and
            // hand back as a writable path for the Rust file service.
            intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("*/*");
            if (suggestedName != null && !suggestedName.isEmpty()) {
                intent.putExtra(Intent.EXTRA_TITLE, suggestedName);
            }
        } else if (directory) {
            intent = new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
        } else {
            intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("*/*");
            intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, multiple);
        }
        intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION
                | Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION);
        try {
            startActivityForResult(intent, PICK);
        } catch (Exception e) {
            Log.w(TAG, "cannot start document picker", e);
            fail();
        }
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != PICK) return;
        if (result != RESULT_OK || data == null) {
            fail();
            return;
        }

        List<Uri> uris = new ArrayList<>();
        if (data.getClipData() != null) {
            for (int i = 0; i < data.getClipData().getItemCount(); i++) {
                uris.add(data.getClipData().getItemAt(i).getUri());
            }
        } else if (data.getData() != null) {
            uris.add(data.getData());
        }

        List<String> paths = new ArrayList<>();
        for (Uri uri : uris) {
            String path = stage(uri);
            if (path != null) {
                paths.add(path);
                // Write back edits to opened documents too, not only to Save
                // As targets. Tree URIs are not readable as files, so skip
                // those (folder picking returns a directory URI).
                if (getIntent().getBooleanExtra("directory", false)) continue;
                saveUri = uri;
                GpuiBridge.registerSaveTarget(path, uri);
            }
        }
        GpuiBridge.fileResult(requestCode, paths.toArray(new String[0]));
        finish();
    }

    private String stage(Uri uri) {
        try {
            takePermission(uri);
            String name = displayName(uri);

            File dir = new File(getCacheDir(), "picked");
            if (!dir.exists() && !dir.mkdirs()) return null;
            File target = unique(dir, name);

            try (InputStream in = getContentResolver().openInputStream(uri);
                 OutputStream out = new FileOutputStream(target)) {
                if (in == null) return null;
                byte[] buffer = new byte[64 * 1024];
                int n;
                while ((n = in.read(buffer)) > 0) out.write(buffer, 0, n);
            }
            return target.getAbsolutePath();
        } catch (Exception e) {
            Log.w(TAG, "cannot stage " + uri, e);
            return null;
        }
    }

    /**
     * A safe file name for a document. Files/Drive/cloud providers answer
     * OpenableColumns; DocumentsContract.getDocumentId throws for providers
     * that are not a DocumentsProvider, which used to fail the whole pick.
     */
    private String displayName(Uri uri) {
        String name = null;
        try (android.database.Cursor cursor = getContentResolver().query(
                uri, new String[]{android.provider.OpenableColumns.DISPLAY_NAME},
                null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) {
                name = cursor.getString(0);
            }
        } catch (Exception e) {
            Log.w(TAG, "no display name for " + uri, e);
        }
        if (name == null || name.isEmpty()) {
            name = uri.getLastPathSegment();
        }
        if (name == null) name = "document";
        int slash = name.lastIndexOf('/');
        if (slash >= 0) name = name.substring(slash + 1);
        if (name.isEmpty() || name.equals(".") || name.equals("..")) name = "document";
        return name;
    }

    private void takePermission(Uri uri) {
        // Prefer read+write, but a read-only provider still has to work.
        int both = Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION;
        try {
            getContentResolver().takePersistableUriPermission(uri, both);
            return;
        } catch (Exception readWriteFailed) {
            try {
                getContentResolver().takePersistableUriPermission(
                        uri, Intent.FLAG_GRANT_READ_URI_PERMISSION);
            } catch (Exception ignored) {
                // Some providers do not grant persistable permissions; the
                // staged copy still works for this process.
            }
        }
    }

    private static File unique(File dir, String name) {
        File f = new File(dir, name);
        int i = 1;
        while (f.exists()) {
            int dot = name.lastIndexOf('.');
            String stem = dot > 0 ? name.substring(0, dot) : name;
            String ext = dot > 0 ? name.substring(dot) : "";
            f = new File(dir, stem + " (" + i++ + ")" + ext);
        }
        return f;
    }

    private void fail() {
        Toast.makeText(this, "No file selected", Toast.LENGTH_SHORT).show();
        GpuiBridge.fileResult(requestCode, new String[0]);
        finish();
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
    }
}
