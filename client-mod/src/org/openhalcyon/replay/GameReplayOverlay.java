package org.openhalcyon.replay;

import android.app.Activity;
import android.app.AlertDialog;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.FrameLayout;

public final class GameReplayOverlay {
    private static final String BUTTON_TAG = "openhalcyon-staged-replay";

    private GameReplayOverlay() {}

    static ReplaySelection.AtomicMove atomicMove() {
        return (source, destination) -> android.system.Os.rename(source.getAbsolutePath(), destination.getAbsolutePath());
    }

    public static void refresh(Activity game) {
        if (android.os.Build.VERSION.SDK_INT < 21) return;
        try {
            View decor = game.getWindow().getDecorView();
            if (!(decor instanceof FrameLayout)) return;
            FrameLayout frame = (FrameLayout) decor;
            View existing = frame.findViewWithTag(BUTTON_TAG);
            PendingReplay pending = new PendingReplay(game.getFilesDir(), atomicMove());
            ReplaySelection selection = new ReplaySelection(game.getExternalCacheDir(), game.getFilesDir(), true, atomicMove());
            if (!pending.exists() || selection.hasSelection()) {
                if (existing != null) frame.removeView(existing);
                return;
            }
            if (existing != null) return;
            Button entry = new Button(game);
            entry.setTag(BUTTON_TAG);
            entry.setText("已备录像");
            entry.setContentDescription("Mount staged replay");
            entry.setAllCaps(false);
            FrameLayout.LayoutParams position = new FrameLayout.LayoutParams(
                    FrameLayout.LayoutParams.WRAP_CONTENT, FrameLayout.LayoutParams.WRAP_CONTENT,
                    Gravity.TOP | Gravity.END);
            position.topMargin = dp(game, 12);
            position.setMarginEnd(dp(game, 12));
            entry.setOnClickListener(view -> discover(game, entry, pending, selection));
            frame.addView(entry, position);
        } catch (RuntimeException optionalOverlayFailure) {
            android.util.Log.w("OpenHalcyonReplay", "Could not show staged replay entry", optionalOverlayFailure);
        }
    }

    private static int dp(Activity game, int value) {
        return Math.round(value * game.getResources().getDisplayMetrics().density);
    }

    private static boolean visible(Activity game) {
        return !game.isFinishing() && !game.isDestroyed() && game.hasWindowFocus();
    }

    private static void discover(Activity game, Button entry, PendingReplay pending, ReplaySelection selection) {
        entry.setEnabled(false);
        PendingReplay.IO.execute(() -> {
            try {
                ReplaySelection.Discovery found = selection.discover();
                game.runOnUiThread(() -> {
                    entry.setEnabled(true);
                    if (!visible(game)) return;
                    if (found.recordings.isEmpty()) {
                        message(game, "No complete recording", "Finish the match and leave the results open. "
                                + found.candidates + " cache manifests were found.");
                        return;
                    }
                    CharSequence[] labels = new CharSequence[found.recordings.size()];
                    for (int index = 0; index < labels.length; index++) labels[index] = found.recordings.get(index).label();
                    new AlertDialog.Builder(game)
                            .setTitle("Choose this match's recording")
                            .setItems(labels, (dialog, index) -> confirm(game, entry, pending, selection, found.recordings.get(index)))
                            .setNegativeButton("Cancel", null)
                            .show();
                });
            } catch (Exception failure) {
                game.runOnUiThread(() -> {
                    entry.setEnabled(true);
                    if (visible(game)) message(game, "Cannot find recording", error(failure));
                });
            }
        });
    }

    private static void confirm(Activity game, Button entry, PendingReplay pending, ReplaySelection selection,
                                ReplaySelection.NativeRecording recording) {
        new AlertDialog.Builder(game)
                .setTitle("Mount staged replay?")
                .setMessage("Confirm that " + recording.label()
                        + " belongs to the finished match on screen and that Replay is closed.")
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Mount", (dialog, action) -> {
                    entry.setEnabled(false);
                    PendingReplay.IO.execute(() -> {
                        try {
                            ReplayBundle mounted = pending.mount(selection, recording);
                            try {
                                ReplayReadObservation.arm(game, recording.pair, recording.session() + "-" + mounted.matchUuid);
                            } catch (RuntimeException observationFailure) {
                                android.util.Log.w("OpenHalcyonReplay", "Could not observe mounted replay reads", observationFailure);
                            }
                            game.runOnUiThread(() -> {
                                refresh(game);
                                if (visible(game)) message(game, "Replay mounted",
                                        mounted.chunks.size() + " chunks. Tap Replay on the game's results screen.");
                            });
                        } catch (Exception failure) {
                            game.runOnUiThread(() -> {
                                entry.setEnabled(true);
                                if (visible(game)) message(game, "Could not mount replay", error(failure));
                            });
                        }
                    });
                }).show();
    }

    static String error(Exception failure) {
        return failure.getClass() == java.io.IOException.class && failure.getMessage() != null
                ? failure.getMessage() : "The replay operation did not complete.";
    }

    private static void message(Activity game, String title, String body) {
        new AlertDialog.Builder(game).setTitle(title).setMessage(body).setPositiveButton("OK", null).show();
    }
}
