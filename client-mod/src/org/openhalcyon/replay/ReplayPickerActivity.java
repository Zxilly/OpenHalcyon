package org.openhalcyon.replay;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import java.io.*;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.zip.ZipFile;

public final class ReplayPickerActivity extends Activity {
    private static final int DOCUMENT_REQUEST = 742;
    // The selector contract is checked on disk before each experimental selection.
    private static final boolean ENABLE_NATIVE_SELECTION = true;
    private static final ExecutorService IO = Executors.newSingleThreadExecutor();
    private TextView status;
    private Button choose;
    private Button inspect;
    private ReplaySelection.NativeRecording nativeRecording;
    private Button apply;
    private Button restore;
    private ReplaySelection selection;
    private Uri document;
    private boolean busy;

    @Override protected void onCreate(Bundle savedState) {
        super.onCreate(savedState);
        selection = new ReplaySelection(getExternalCacheDir(), getFilesDir(), ENABLE_NATIVE_SELECTION,
                (source, destination) -> android.system.Os.rename(source.getAbsolutePath(), destination.getAbsolutePath()));
        LinearLayout panel = new LinearLayout(this);
        panel.setOrientation(LinearLayout.VERTICAL);
        int inset = Math.round(24 * getResources().getDisplayMetrics().density);
        panel.setPadding(inset, inset, inset, inset);
        TextView title = new TextView(this);
        title.setText("OpenHalcyon Replay");
        title.setTextSize(26);
        panel.addView(title);
        TextView guidance = new TextView(this);
        guidance.setText("First finish a match in the game and leave its results screen open. "
                +  "Choose the native recording from that match and an OpenHalcyon replay ZIP. "
                + "Open Replay on the results screen. Use Restore after viewing.");
        if (!ENABLE_NATIVE_SELECTION) {
            guidance.setText("Choose an OpenHalcyon replay ZIP to verify its contents. "
                    + "Opening it in the native game is unavailable on this build.");
        }
        panel.addView(guidance);
        status = new TextView(this);
        status.setPadding(0, inset, 0, inset);
        panel.addView(status);
        inspect = button(panel, "Choose current native recording", view -> inspectNative());
        choose = button(panel, "Choose replay ZIP", view -> openDocument());
        apply = button(panel, ENABLE_NATIVE_SELECTION ? "Validate and select replay" : "Validate replay archive",
                view -> {
                    if (ENABLE_NATIVE_SELECTION) confirmSelection();
                    else if (document != null) {
                        Uri uri = document;
                        runAction(() -> importDocument(uri, null));
                    }
                });
        restore = button(panel, "Restore original recording", view -> runAction(() -> {
            ReplaySelection.RestoreOutcome outcome = selection.restore();
            nativeRecording = null;
            if (outcome == ReplaySelection.RestoreOutcome.RESTORED) return "Original recording restored.";
            if (outcome == ReplaySelection.RestoreOutcome.GAME_SELECTION_CHANGED) return "The game’s later selection was kept.";
            return "The original recording is no longer in the cache. Saved selection cleared.";
        }));
        button(panel, "Back", view -> finish());
        ScrollView scroll = new ScrollView(this);
        scroll.addView(panel);
        setContentView(scroll);
        refresh(selection.hasSelection() ? "An imported replay selection is pending restore." : "Choose an archive.");
    }

    private Button button(LinearLayout layout, String label, android.view.View.OnClickListener listener) {
        Button button = new Button(this);
        button.setText(label);
        button.setAllCaps(false);
        button.setOnClickListener(listener);
        layout.addView(button);
        return button;
    }

    private void openDocument() {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        // Providers disagree on custom ZIP extensions. Validate contents after selection.
        intent.setType("*/*");
        intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        try {
            startActivityForResult(intent, DOCUMENT_REQUEST);
        } catch (android.content.ActivityNotFoundException exception) {
            refresh("No document picker is available.");
        }
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request == DOCUMENT_REQUEST && result == RESULT_OK && data != null
                && data.getData() != null && "content".equals(data.getData().getScheme())) {
            document = data.getData();
            refresh("Archive chosen. Select it while the game is on its results screen.");
        }
    }

    private void inspectNative() {
        if (busy) return;
        busy = true;
        refresh("Inspecting the game cache…");
        IO.submit(() -> {
            try {
                ReplaySelection.Discovery found = selection.discover();
                runOnUiThread(() -> {
                    busy = false;
                    if (isDestroyed()) return;
                    String counts = "Game cache: " + found.candidates + " manifests, " + found.recordings.size()
                            + " eligible, " + found.badFormat + " unsupported format, " + found.incomplete + " incomplete."
                            + (found.unconfirmedAlias == 0 ? "" : " Current alias has no verified named session.");
                    refresh(counts);
                    if (found.recordings.isEmpty()) return;
                    CharSequence[] labels = new CharSequence[found.recordings.size()];
                    for (int i = 0; i < labels.length; i++) labels[i] = found.recordings.get(i).label();
                    new AlertDialog.Builder(this)
                            .setTitle("Choose the open match’s recording")
                            .setItems(labels, (dialog, pick) -> {
                                nativeRecording = found.recordings.get(pick);
                                refresh("Selected " + nativeRecording.label() + ". Choose a replay ZIP if needed.");
                            })
                            .setNegativeButton("Cancel", null)
                            .show();
                });
            } catch (IOException failure) {
                runOnUiThread(() -> {
                    busy = false;
                    if (!isDestroyed()) refresh(failure.getMessage());
                });
            }
        });
    }

    private void confirmSelection() {
        if (document == null) return;
        Uri uri = document;
        ReplaySelection.NativeRecording current = nativeRecording;
        if (current == null) return;
        new AlertDialog.Builder(this)
                .setTitle("Select imported replay?")
                .setMessage("The game currently selects recording " + current.label()
                        + ". Confirm it is the match on the open results screen and Replay is closed.")
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Validate and select", (dialog, which) -> runAction(() -> importDocument(uri, current)))
                .show();
    }

    private String importDocument(Uri uri, ReplaySelection.NativeRecording current) throws Exception {
        File local = File.createTempFile("openhalcyon-import-", ".zip", getCacheDir());
        try {
            try (InputStream input = getContentResolver().openInputStream(uri);
                 FileOutputStream output = new FileOutputStream(local)) {
                ReplayBundle.require(input != null, "Could not open the selected document.");
                ReplayBundle.copyBounded(input, output, ReplayBundle.MAX_BYTES);
            }
            try (ZipFile zip = new ZipFile(local)) {
                ReplayBundle bundle = ReplayBundle.validate(zip);
                if (!ENABLE_NATIVE_SELECTION) {
                    return "Archive verified. Native replay selection has not been confirmed on this game build.";
                }
                selection.select(zip, bundle, current);
                return "Replay selected (" + bundle.chunks.size() + " chunks, "
                        + (bundle.terminalTick / 20) + " seconds). Return to the game and open Replay.";
            }
        } finally {
            local.delete();
        }
    }

    private interface Work { String run() throws Exception; }

    private void runAction(Work work) {
        if (busy) return;
        busy = true;
        refresh("Working…");
        IO.submit(() -> {
            String result;
            try {
                result = work.run();
            } catch (Exception exception) {
                // Keep provider paths, URI text, and native file names out of user-facing errors.
                String message = exception.getMessage();
                result = exception.getClass() == IOException.class && message != null
                        ? message : "Replay could not be selected or restored. The original recording was kept.";
            }
            String message = result;
            runOnUiThread(() -> {
                busy = false;
                if (!isDestroyed()) refresh(message);
            });
        });
    }

    private void refresh(String message) {
        status.setText(message);
        boolean pending = selection.hasSelection();
        inspect.setEnabled(!busy && !pending && ENABLE_NATIVE_SELECTION);
        choose.setEnabled(!busy && !pending);
        apply.setEnabled(!busy && !pending && document != null && (!ENABLE_NATIVE_SELECTION || nativeRecording != null));
        restore.setEnabled(!busy && pending);
    }
}
