package com.devicebreeder.otg;

import java.io.IOException;
import java.util.function.BooleanSupplier;

final class BootloaderConnection {
    interface Attempt {
        String run(boolean reopen) throws IOException;
    }

    private boolean identified;
    private boolean reopened;

    void identified() {
        identified = true;
    }

    boolean beforeIdentification() {
        return !identified;
    }

    // A retry is part of the same job. Never replay a chip check, erase, write or verification.
    String connect(BooleanSupplier disconnected, Attempt attempt) throws IOException {
        try {
            return attempt.run(false);
        } catch (IOException error) {
            if (identified || reopened || disconnected.getAsBoolean()) throw error;
            reopened = true;
            return attempt.run(true);
        }
    }

    static boolean sameSerial(String first, String second) {
        if (first == null || first.trim().isEmpty() || second == null) return false;
        String key = FlashHistory.macKey(first);
        return key != null ? key.equals(FlashHistory.macKey(second)) : first.equals(second);
    }
}
