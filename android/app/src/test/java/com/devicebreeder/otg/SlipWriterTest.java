package com.devicebreeder.otg;

import org.junit.Test;

import java.io.IOException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

import static org.junit.Assert.*;

public class SlipWriterTest {
    private static final byte[] END = {(byte) 0xc0};

    @Test public void escapedPayloadAndDelimitersUseOneWritePerFrame() throws IOException {
        List<byte[]> frames = new ArrayList<>();
        SlipWriter writer = new SlipWriter((data, length, timeout) -> {
            assertEquals(600, timeout);
            frames.add(Arrays.copyOf(data, length));
        });
        for (int i = 0; i < 2; i++) {
            writer.append(END, 1, 650);
            writer.append(new byte[]{0, 8, 99}, 2, 640);
            writer.append(new byte[]{-37, -36, -37, -35}, 4, 625);
            assertEquals(i, frames.size());
            writer.append(END, 1, 600);
            assertArrayEquals(new byte[]{-64, 0, 8, -37, -36, -37, -35, -64}, frames.get(i));
        }
    }

    @Test public void retryDiscardsAnIncompleteFrame() throws IOException {
        SlipWriter writer = new SlipWriter((data, length, timeout) ->
                assertArrayEquals(new byte[]{-64, 8, -64}, Arrays.copyOf(data, length)));
        writer.append(END, 1, 650);
        assertThrows(IOException.class, () -> writer.append(new byte[16384], 16384, 650));
        writer.reset();
        writer.append(END, 1, 650);
        writer.append(new byte[]{8}, 1, 650);
        writer.append(END, 1, 650);
    }
}
