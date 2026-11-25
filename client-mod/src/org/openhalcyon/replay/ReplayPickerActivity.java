package org.openhalcyon.replay;

import android.app.Activity;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import java.io.InputStream;
import java.io.OutputStream;

public final class ReplayPickerActivity extends Activity {
    private static final int DOCUMENT_REQUEST = 742;
    private static final int BACKUP_REQUEST = 743;
    private TextView status;
    private Button choose;
    private Button cancel;
    private Button restore;
    private Button saveBackup;
    private Button diagnose;
    private Button archive;
    private ReplaySelection selection;
    private ReplayNameSwap swap;
    private PendingReplay pending;
    private boolean busy;

    @Override protected void onCreate(Bundle savedState) {
        super.onCreate(savedState);
        ExitHistory.start(this, false);
        ReplayHttpApi.start(this);
        pending = new PendingReplay(getFilesDir(), GameReplayOverlay.atomicMove());
        selection = new ReplaySelection(getExternalCacheDir(), getFilesDir(), true, GameReplayOverlay.atomicMove());
        swap = GameReplayOverlay.originalNameSwap(this);
        LinearLayout panel = new LinearLayout(this);
        panel.setOrientation(LinearLayout.VERTICAL);
        int inset = Math.round(24 * getResources().getDisplayMetrics().density);
        panel.setPadding(inset, inset, inset, inset);
        TextView title = new TextView(this);
        title.setText("OpenHalcyon Replay");
        title.setTextSize(26);
        panel.addView(title);
        TextView guidance = new TextView(this);
        guidance.setText("Stage an OpenHalcyon replay ZIP before playing. At the game's results screen, "
                + "tap 已备录像, choose this match's native recording and mount the staged replay. Then tap Replay.");
        panel.addView(guidance);
        status = new TextView(this);
        status.setPadding(0, inset, 0, inset);
        panel.addView(status);
        choose = button(panel, "Choose and stage replay ZIP", view -> openDocument());
        cancel = button(panel, "Cancel staged replay", view -> runAction(() -> {
            pending.cancel();
            return "Staged archive cleared.";
        }));
        restore = button(panel, "Restore original recording", view -> new android.app.AlertDialog.Builder(this)
                .setTitle("Restore original recording?")
                .setMessage("Close Replay in the game first.")
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Restore", (dialog, action) -> runAction(() -> {
            ReplayReadObservation.stop();
            if (swap.active()) {
                return swap.restore() ? "Original recording restored."
                        : "Original recording restored. The private backup was also kept.";
            }
            ReplaySelection.RestoreOutcome outcome = selection.restore();
            if (outcome == ReplaySelection.RestoreOutcome.RESTORED) return "Original recording restored.";
            if (outcome == ReplaySelection.RestoreOutcome.GAME_SELECTION_CHANGED) return "The game’s later selection was kept.";
            return "The original recording is no longer in the cache. Saved selection cleared.";
        })).show());
        saveBackup = button(panel, "Save original backup", view -> {
            Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("application/zip");
            intent.putExtra(Intent.EXTRA_TITLE, "original-game-replay-backup.zip");
            try {
                startActivityForResult(intent, BACKUP_REQUEST);
            } catch (android.content.ActivityNotFoundException exception) {
                refresh("No document picker is available.");
            }
        });
        diagnose = button(panel, "Check recovery files", view -> runAction(() -> swap.diagnose(pending.stagedBundle())));
        archive = button(panel, "Keep current files and archive backup", view ->
                new android.app.AlertDialog.Builder(this)
                        .setTitle("End this recovery without restoring?")
                        .setMessage("Existing game files stay as they are, including imported or changed chunks. "
                                + "The original is kept privately. Save a copy of the backup first if you need it outside the app.")
                        .setNegativeButton("Cancel", null)
                        .setPositiveButton("Keep files and archive", (dialog, action) -> runAction(() -> {
                            swap.archiveWithoutRestoring();
                            return "Recovery archived without restoring. Current game files were kept.";
                        })).show());
        button(panel, "Back", view -> finish());
        ScrollView scroll = new ScrollView(this);
        scroll.addView(panel);
        setContentView(scroll);
        refresh("");
    }

    @Override protected void onResume() {
        super.onResume();
        refresh("");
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
        if (result != RESULT_OK || data == null || data.getData() == null
                || !"content".equals(data.getData().getScheme())) return;
        Uri uri = data.getData();
        if (request == BACKUP_REQUEST) {
            runAction(() -> {
                try (OutputStream destination = getContentResolver().openOutputStream(uri, "w")) {
                    if (destination == null) throw new java.io.IOException("Could not open the backup destination.");
                    swap.exportOriginal(destination);
                    return "Original replay backup ZIP saved. The recovery record remains active.";
                }
            });
        } else if (request == DOCUMENT_REQUEST) {
            runAction(() -> {
                try (InputStream source = getContentResolver().openInputStream(uri)) {
                    ReplayBundle bundle = pending.stage(source);
                    return "Archive verified and staged (" + bundle.chunks.size() + " chunks).";
                }
            });
        }
    }

    private interface Work { String run() throws Exception; }

    private void runAction(Work work) {
        if (busy) return;
        busy = true;
        refresh("Working…");
        PendingReplay.IO.execute(() -> {
            String result;
            try {
                result = work.run();
            } catch (Exception failure) {
                result = GameReplayOverlay.error(failure);
            }
            String message = result;
            runOnUiThread(() -> {
                busy = false;
                if (!isDestroyed()) refresh(message);
            });
        });
    }

    private void refresh(String message) {
        boolean mounted = selection.hasSelection() || swap.active();
        boolean staged = pending.exists();
        status.setText((message.isEmpty() ? "" : message + "\n") + (mounted
                ? "A replay is mounted. Restore it when done."
                : staged ? "A verified archive is staged." : "No archive staged."));
        String observation = ReplayReadObservation.summary(this);
        if (!observation.isEmpty()) status.append("\n\n" + observation);
        choose.setEnabled(!busy && !mounted);
        cancel.setEnabled(!busy && staged);
        restore.setEnabled(!busy && mounted);
        saveBackup.setEnabled(!busy && swap.active());
        diagnose.setEnabled(!busy && swap.active());
        archive.setEnabled(!busy && swap.active());
    }
}
