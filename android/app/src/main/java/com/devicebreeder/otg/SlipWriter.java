package com.devicebreeder.otg;

import java.io.IOException;

// esp-serial-flasher sends delimiters, data and escape sequences separately.
// Send a complete encoded frame in one USB write, including the two delimiters.
final class SlipWriter {
    interface Output {
        void write(byte[] bytes, int length, int timeout) throws IOException;
    }

    private final Output output;
    private final byte[] frame = new byte[16384];
    private int used;

    SlipWriter(Output output) {
        this.output = output;
    }

    void reset() {
        used = 0;
    }

    void append(byte[] bytes, int length, int timeout) throws IOException {
        if (length <= 0 || length > frame.length - used) throw new IOException("Invalid USB frame size.");
        boolean delimiter = length == 1 && bytes[0] == (byte) 0xc0;
        if (used == 0 && !delimiter) throw new IOException("Missing USB frame delimiter.");
        System.arraycopy(bytes, 0, frame, used, length);
        used += length;
        if (delimiter && used > 1) {
            int size = used;
            used = 0;
            output.write(frame, size, Math.max(1, timeout));
        }
    }
}
