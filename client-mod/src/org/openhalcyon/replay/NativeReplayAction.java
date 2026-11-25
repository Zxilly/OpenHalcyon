package org.openhalcyon.replay;

import android.app.Activity;
import android.graphics.Bitmap;
import android.graphics.Rect;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.view.MotionEvent;
import android.view.PixelCopy;
import android.view.SurfaceView;
import android.view.View;
import android.view.ViewGroup;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;

final class NativeReplayAction {
    static boolean foreground(Activity game) {
        return game != null && !game.isFinishing() && !game.isDestroyed() && game.hasWindowFocus();
    }

    static ReplaySettlement.Screen settlement(Activity game, boolean play) throws InterruptedException {
        if (Build.VERSION.SDK_INT < 26) return ReplaySettlement.Screen.UNKNOWN;
        return Api26.settlement(game, play);
    }

    private static final class Api26 {
        static ReplaySettlement.Screen settlement(Activity game, boolean play) throws InterruptedException {
            CountDownLatch done = new CountDownLatch(1);
            AtomicBoolean allowed = new AtomicBoolean(true);
            AtomicReference<ReplaySettlement.Screen> result = new AtomicReference<>(ReplaySettlement.Screen.UNKNOWN);
            Handler ui = new Handler(Looper.getMainLooper());
            ui.post(() -> {
                if (!foreground(game) || !allowed.get()) {
                    done.countDown();
                    return;
                }
                SurfaceView surface = gameSurface(game.getWindow().getDecorView());
                if (surface == null || !surface.getHolder().getSurface().isValid()) {
                    done.countDown();
                    return;
                }
                Rect frame = surface.getHolder().getSurfaceFrame();
                int width = frame.width();
                int height = frame.height();
                if (height != ReplaySettlement.HEIGHT
                        || (width != ReplaySettlement.GAME_WIDTH && width != ReplaySettlement.LETTERBOXED_WIDTH)
                        || width != surface.getWidth() || height != surface.getHeight()) {
                    done.countDown();
                    return;
                }
                Bitmap bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888);
                try {
                    PixelCopy.request(surface, bitmap, status -> {
                        try {
                            if (status != PixelCopy.SUCCESS || !foreground(game) || !allowed.compareAndSet(true, false)) return;
                            ReplaySettlement.Result current = ReplaySettlement.check(width, height, bitmap::getPixel);
                            if (surface.getWidth() != width || surface.getHeight() != height) return;
                            if (play && (current.screen != ReplaySettlement.Screen.CARRIER_SETTLEMENT
                                    || !dispatch(game, surface, current.origin + ReplaySettlement.BUTTON_X))) return;
                            result.set(current.screen);
                        } finally {
                            bitmap.recycle();
                            done.countDown();
                        }
                    }, ui);
                } catch (IllegalArgumentException invalidSource) {
                    bitmap.recycle();
                    done.countDown();
                }
            });
            if (!done.await(3, TimeUnit.SECONDS)) allowed.set(false);
            return result.get();
        }
    }

    private static SurfaceView gameSurface(View view) {
        if (view instanceof android.opengl.GLSurfaceView) return (SurfaceView) view;
        if (view instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) view;
            for (int index = 0; index < group.getChildCount(); index++) {
                SurfaceView found = gameSurface(group.getChildAt(index));
                if (found != null) return found;
            }
        }
        return null;
    }

    private static boolean dispatch(Activity game, SurfaceView surface, int x) {
        int[] location = new int[2];
        surface.getLocationInWindow(location);
        long time = SystemClock.uptimeMillis();
        MotionEvent down = MotionEvent.obtain(time, time, MotionEvent.ACTION_DOWN, location[0] + x,
                location[1] + ReplaySettlement.BUTTON_Y, 0);
        MotionEvent up = MotionEvent.obtain(time, time, MotionEvent.ACTION_UP, location[0] + x,
                location[1] + ReplaySettlement.BUTTON_Y, 0);
        down.setSource(android.view.InputDevice.SOURCE_TOUCHSCREEN);
        up.setSource(android.view.InputDevice.SOURCE_TOUCHSCREEN);
        try {
            boolean handled = game.dispatchTouchEvent(down);
            return game.dispatchTouchEvent(up) || handled;
        } finally {
            down.recycle();
            up.recycle();
        }
    }
}
