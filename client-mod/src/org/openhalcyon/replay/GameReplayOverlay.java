package org.openhalcyon.replay;

import android.app.Activity;
import android.app.AlertDialog;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.FrameLayout;

public final class GameReplayOverlay {
    private static final String BUTTON_TAG = "openhalcyon-staged-replay";

    private static boolean recoveryChecked;

    private GameReplayOverlay() {}

    static ReplaySelection.AtomicMove atomicMove() {
        return (source, destination) -> android.system.Os.rename(source.getAbsolutePath(), destination.getAbsolutePath());
    }

    static ReplayNameSwap originalNameSwap(Activity game) {
        java.io.File cache = game.getExternalCacheDir();
        return new ReplayNameSwap(cache, game.getFilesDir(), atomicMove(), directory -> {
            java.io.FileDescriptor fd = android.system.Os.open(directory.getAbsolutePath(),
                    android.system.OsConstants.O_RDONLY, 0);
            try {
                android.system.Os.fsync(fd);
            } catch (android.system.ErrnoException failure) {
                if (directory.equals(cache) && (failure.errno == android.system.OsConstants.EINVAL
                        || failure.errno == android.system.OsConstants.EOPNOTSUPP
                        || failure.errno == android.system.OsConstants.ENOSYS)) {
                    throw new ReplayNameSwap.DirectorySyncUnavailable(failure);
                }
                throw failure;
            } finally {
                android.system.Os.close(fd);
            }
        });
    }

    public static void refresh(Activity game) {
        ExitHistory.start(game, true);
        ReplayHttpApi.gameResumed(game);
        if (android.os.Build.VERSION.SDK_INT < 21) return;
        try {
            View decor = game.getWindow().getDecorView();
            if (!(decor instanceof FrameLayout)) return;
            FrameLayout frame = (FrameLayout) decor;
            View existing = frame.findViewWithTag(BUTTON_TAG);
            PendingReplay pending = new PendingReplay(game.getFilesDir(), atomicMove());
            ReplaySelection selection = new ReplaySelection(game.getExternalCacheDir(), game.getFilesDir(), true, atomicMove());
            ReplayNameSwap swap = originalNameSwap(game);
            boolean recovering = !recoveryChecked && swap.active();
            recoveryChecked = true;
            if (recovering) {
                PendingReplay.IO.execute(() -> {
                    try {
                        swap.restore();
                    } catch (Exception failure) {
                        android.util.Log.w("OpenHalcyonReplay", "Replay restoration requires operator review");
                    }
                    game.runOnUiThread(() -> {
                        if (!game.isDestroyed()) refresh(game);
                    });
                });
            }
            boolean mounted = swap.active();
            if ((!pending.exists() && !mounted) || selection.hasSelection()) {
                if (existing != null) frame.removeView(existing);
                return;
            }
            if (existing != null && String.valueOf(existing.getContentDescription()).equals(mounted ? "Restore original replay" : "Mount staged replay")) {
                if (!recovering) existing.setEnabled(true);
                return;
            }
            if (existing != null) frame.removeView(existing);
            Button entry = new Button(game);
            entry.setTag(BUTTON_TAG);
            entry.setText(mounted ? "恢复原录像" : "已备录像");
            entry.setContentDescription(mounted ? "Restore original replay" : "Mount staged replay");
            entry.setAllCaps(false);
            FrameLayout.LayoutParams position = new FrameLayout.LayoutParams(
                    FrameLayout.LayoutParams.WRAP_CONTENT, FrameLayout.LayoutParams.WRAP_CONTENT,
                    Gravity.TOP | Gravity.END);
            position.topMargin = dp(game, 12);
            position.setMarginEnd(dp(game, 12));
            entry.setEnabled(!recovering);
            entry.setOnClickListener(view -> {
                if (mounted) confirmRestore(game, entry, swap);
                else discover(game, entry, pending, selection, swap);
            });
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

    private static void discover(Activity game, Button entry, PendingReplay pending, ReplaySelection selection, ReplayNameSwap swap) {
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
                            .setItems(labels, (dialog, index) -> confirm(game, entry, pending, swap, found.recordings.get(index)))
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

    private static void confirm(Activity game, Button entry, PendingReplay pending, ReplayNameSwap swap,
                                ReplaySelection.NativeRecording recording) {
        new AlertDialog.Builder(game)
                .setTitle("Mount staged replay?")
                .setMessage("Confirm that " + recording.label()
                        + " belongs to the finished match on screen and Replay is closed. Original files are backed up before mounting.")
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Mount", (dialog, action) -> {
                    entry.setEnabled(false);
                    PendingReplay.IO.execute(() -> {
                        try {
                            ReplayBundle mounted = pending.mount(swap, recording);
                            try {
                                ReplayReadObservation.arm(game, recording.pair, mounted.chunks.size());
                            } catch (RuntimeException observationFailure) {
                                android.util.Log.w("OpenHalcyonReplay", "Could not observe mounted replay reads", observationFailure);
                            }
                            game.runOnUiThread(() -> {
                                refresh(game);
                                if (visible(game)) message(game, "Replay mounted",
                                        mounted.chunks.size() + " chunks. Tap Replay, then close it and tap 恢复原录像.");
                            });
                        } catch (Exception failure) {
                            game.runOnUiThread(() -> {
                                entry.setEnabled(true);
                                if (swap.active()) refresh(game);
                                if (visible(game)) message(game, "Could not mount replay", error(failure));
                            });
                        }
                    });
                }).show();
    }

    private static void confirmRestore(Activity game, Button entry, ReplayNameSwap swap) {
        new AlertDialog.Builder(game).setTitle("Restore original replay?")
                .setMessage("Close the game's Replay before restoring its recorded files.")
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Restore", (dialog, action) -> {
                    entry.setEnabled(false);
                    PendingReplay.IO.execute(() -> {
                        try {
                            ReplayReadObservation.stop();
                            boolean backupReleased = swap.restore();
                            game.runOnUiThread(() -> {
                                refresh(game);
                                if (!backupReleased && visible(game)) message(game, "Original replay restored",
                                        "The original recording was restored and its private backup was kept.");
                            });
                        } catch (Exception failure) {
                            game.runOnUiThread(() -> {
                                entry.setEnabled(true);
                                if (visible(game)) message(game, "Could not restore replay", error(failure));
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
