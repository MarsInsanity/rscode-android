package com.rscode.android;

import android.app.NativeActivity;
import android.os.Bundle;
import android.text.InputType;
import android.util.Log;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;

/**
 * NativeActivity host for the GPUI runtime.
 *
 * The NDK side (android-activity's native-activity backend) owns the render
 * thread and receives touch and hardware-input events from Android's input
 * queue. This class exists for the Android APIs a native thread cannot use:
 * providing a View for the soft keyboard and keeping a Context for the
 * SAF/clipboard bridges.
 */
public class GpuiActivity extends NativeActivity {
    private static final String TAG = "GpuiActivity";
    private GpuiInputView inputView;
    private static java.lang.ref.WeakReference<View> inputViewRef =
            new java.lang.ref.WeakReference<>(null);

    /** The IME-owned view, for GpuiBridge.showIme when nothing has focus. */
    static View inputView() {
        return inputViewRef.get();
    }

    @Override
    public void onCreate(Bundle savedInstanceState) {
        // Attach before super.onCreate: NativeActivity starts the native
        // thread inside it, and that thread reads the files dir to derive
        // every data path. Attaching afterwards is a race that can leave the
        // app with no writable root.
        GpuiBridge.attach(this);
        GpuiWebView.attach(this);
        super.onCreate(savedInstanceState);

        // Android asks the focused View for an InputConnection, not the
        // Activity. NativeActivity has no content view, so add a tiny invisible
        // one that only exists to own the IME connection.
        inputView = new GpuiInputView(this);
        addContentView(inputView, new ViewGroup.LayoutParams(1, 1));
        inputView.requestFocus();
        inputViewRef = new java.lang.ref.WeakReference<>(inputView);
        Log.i(TAG, "created; native library rscode_android loaded by NativeActivity");
    }

    @Override
    protected void onResume() {
        super.onResume();
        // Detaching a physical keyboard, returning from the SAF picker, or
        // any config change can drop view focus. Without a focused view the
        // IME has no InputConnection to talk to, so the keyboard never pops.
        View v = inputView;
        if (v != null) v.requestFocus();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            View v = inputView;
            if (v != null) v.requestFocus();
        }
    }

    @Override
    protected void onDestroy() {
        GpuiWebView.detach(this);
        GpuiBridge.detach(this);
        super.onDestroy();
    }

    /** Android Back becomes a Back keystroke in GPUI, not a finish(). */
    @Override
    public void onBackPressed() {
        GpuiBridge.keyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_BACK, 0, 0);
        GpuiBridge.keyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_BACK, 0, 0);
    }

    private static final class GpuiInputView extends View {
        GpuiInputView(GpuiActivity activity) {
            super(activity);
            setFocusable(true);
            setFocusableInTouchMode(true);
        }

        @Override
        public InputConnection onCreateInputConnection(EditorInfo outAttrs) {
            // GPUI owns the visible text field; Android only supplies the IME.
            // NO_EXTRACT_UI stops the keyboard drawing its own editor over
            // GPUI's, and MULTI_LINE lets Enter reach the editor.
            outAttrs.inputType = InputType.TYPE_CLASS_TEXT
                    | InputType.TYPE_TEXT_FLAG_MULTI_LINE
                    | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI | EditorInfo.IME_ACTION_NONE;
            return new GpuiInputConnection(this);
        }
    }

    private static final class GpuiInputConnection extends BaseInputConnection {
        GpuiInputConnection(View target) {
            super(target, true);
        }

        @Override
        public boolean commitText(CharSequence text, int newCursorPosition) {
            GpuiBridge.imeCommit(text == null ? "" : text.toString());
            return true;
        }

        @Override
        public boolean setComposingText(CharSequence text, int newCursorPosition) {
            String value = text == null ? "" : text.toString();
            GpuiBridge.imeComposition(value, 0, value.length());
            return true;
        }

        @Override
        public boolean finishComposingText() {
            GpuiBridge.imeComposition("", 0, 0);
            return true;
        }

        @Override
        public boolean deleteSurroundingText(int beforeLength, int afterLength) {
            GpuiBridge.imeDelete(beforeLength, afterLength);
            return true;
        }

        @Override
        public boolean sendKeyEvent(KeyEvent event) {
            GpuiBridge.keyEvent(event.getAction(), event.getKeyCode(),
                    event.getMetaState(), event.getUnicodeChar());
            return true;
        }

        @Override
        public boolean performEditorAction(int actionCode) {
            GpuiBridge.imeAction(actionCode);
            return true;
        }
    }
}
