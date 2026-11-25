package org.openhalcyon.replay;

/** Conservative recognition of the stock Chinese finished-game buttons at recorded resolution. */
final class ReplaySettlement {
    static final int HEIGHT = 1080;
    static final int GAME_WIDTH = 2250;
    static final int LETTERBOXED_WIDTH = 2340;
    static final int BUTTON_X = 205;
    static final int BUTTON_Y = 852;

    private static final int[] CENTERS_X = {BUTTON_X, 592, 1655, 2045};
    // Sparse bright-pixel masks of Replay / Rate / Build / Done. No score or roster pixels.
    private static final long[][] BUTTONS = {
        {0x000794002202L, 0x200004032000L},
        {0x000794000420L, 0x7c0408400000L},
        {0x000118108388L, 0x15f148049000L},
        {0x00010000001aL, 0x30c3044aa000L}
    };

    interface Pixels {
        int read(int x, int y);
    }

    enum Screen { UNKNOWN, CARRIER_SETTLEMENT, REPLAY_SETTLEMENT }

    static final class Result {
        final Screen screen;
        final int origin;

        Result(Screen screen, int origin) {
            this.screen = screen;
            this.origin = origin;
        }
    }

    static Result check(int width, int height, Pixels pixels) {
        if (height != HEIGHT || (width != GAME_WIDTH && width != LETTERBOXED_WIDTH)) {
            return new Result(Screen.UNKNOWN, -1);
        }
        Screen left = classify(0, pixels);
        if (width == GAME_WIDTH) return new Result(left, 0);
        Screen right = classify(90, pixels);
        if (left != Screen.UNKNOWN && right == Screen.UNKNOWN) return new Result(left, 0);
        if (left == Screen.UNKNOWN && right != Screen.UNKNOWN) return new Result(right, 90);
        return new Result(Screen.UNKNOWN, -1);
    }

    private static Screen classify(int origin, Pixels pixels) {
        if (differences(1, origin, pixels) > 2 || differences(3, origin, pixels) > 2) {
            return Screen.UNKNOWN;
        }
        int replay = differences(0, origin, pixels);
        int build = differences(2, origin, pixels);
        if (replay <= 2 && build <= 2) return Screen.CARRIER_SETTLEMENT;
        if (replay >= 12 && build >= 16) return Screen.REPLAY_SETTLEMENT;
        return Screen.UNKNOWN;
    }

    private static int differences(int index, int origin, Pixels pixels) {
        long top = 0;
        long bottom = 0;
        for (int row = 0; row < 8; row++) {
            long line = 0;
            for (int col = 0; col < 12; col++) {
                int pixel = pixels.read(origin + CENTERS_X[index] - 33 + col * 6, BUTTON_Y - 17 + 5 * row);
                boolean bright = ((pixel >>> 16) & 255) > 130
                        && ((pixel >>> 8) & 255) > 130 && (pixel & 255) > 130;
                line = (line << 1) | (bright ? 1 : 0);
            }
            if (row < 4) top = (top << 12) | line;
            else bottom = (bottom << 12) | line;
        }
        return Long.bitCount(top ^ BUTTONS[index][0]) + Long.bitCount(bottom ^ BUTTONS[index][1]);
    }
}
