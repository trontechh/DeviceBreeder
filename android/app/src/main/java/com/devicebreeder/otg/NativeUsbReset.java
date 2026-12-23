package com.devicebreeder.otg;

import java.io.IOException;
import java.util.function.IntConsumer;

final class NativeUsbReset {
    static final int DTR = 1;
    static final int RTS = 2;

    interface ControlLines {
        void set(int state) throws IOException;
    }

    static final class ControlTransferException extends IOException {
        ControlTransferException() {
            super("ESP32-S3 USB reset did not respond. Hold BOOT, tap EN/RESET, release BOOT, then tap Retry.");
        }
    }

    private NativeUsbReset() {}

    // ESP32-S3 Technical Reference Manual, "Reset SoC into Download Mode".
    // Send the complete CDC state at each step so a separate line write cannot create an extra edge.
    static void enter(ControlLines lines, IntConsumer delay, Runnable resetting, int holdMillis)
            throws IOException {
        lines.set(0);
        delay.accept(holdMillis);
        lines.set(DTR);
        delay.accept(holdMillis);
        lines.set(DTR | RTS);
        resetting.run();
        lines.set(RTS);
        delay.accept(holdMillis);
        lines.set(0);
        delay.accept(250);
    }

    static void bootFromFlash(ControlLines lines, IntConsumer delay) throws IOException {
        lines.set(0);
        lines.set(RTS);
        delay.accept(100);
        lines.set(0);
    }
}
