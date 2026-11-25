package org.openhalcyon.replay;

import java.awt.image.BufferedImage;
import java.io.File;
import javax.imageio.ImageIO;

public final class ReplaySettlementTest {
    public static void main(String[] args) throws Exception {
        assertScreen(ReplaySettlement.Screen.UNKNOWN, new BufferedImage(2340, 1080, BufferedImage.TYPE_INT_RGB));
        for (int index = 0; index < args.length; index += 2) {
            assertScreen(ReplaySettlement.Screen.valueOf(args[index]), ImageIO.read(new File(args[index + 1])));
        }
    }

    private static void assertScreen(ReplaySettlement.Screen wanted, BufferedImage image) {
        ReplaySettlement.Screen actual = ReplaySettlement.check(image.getWidth(), image.getHeight(), image::getRGB).screen;
        if (actual != wanted) throw new AssertionError("Expected " + wanted + " got " + actual);
    }
}
