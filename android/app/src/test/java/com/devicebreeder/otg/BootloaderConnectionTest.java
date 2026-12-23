package com.devicebreeder.otg;

import org.junit.Test;

import java.io.IOException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

import static org.junit.Assert.*;

public class BootloaderConnectionTest {
    @Test public void startupIoFailureReopensOnceWithinTheSameJob() throws IOException {
        BootloaderConnection session = new BootloaderConnection();
        List<Boolean> opens = new ArrayList<>();
        String result = session.connect(() -> false, reopen -> {
            opens.add(reopen);
            if (!reopen) throw new IOException("USB write timed out");
            session.identified();
            return "success";
        });
        assertEquals(Arrays.asList(false, true), opens);
        assertEquals("success", result);
    }

    @Test public void persistentIoFailureStopsAfterOneReopen() {
        List<Boolean> opens = new ArrayList<>();
        assertThrows(IOException.class, () -> new BootloaderConnection().connect(() -> false, reopen -> {
            opens.add(reopen);
            throw new IOException("No ROM reply");
        }));
        assertEquals(Arrays.asList(false, true), opens);
    }

    @Test public void disconnectAndPostIdentificationFailuresAreNeverReplayed() {
        for (boolean disconnected : new boolean[]{false, true}) {
            BootloaderConnection session = new BootloaderConnection();
            assertThrows(IOException.class, () -> session.connect(() -> disconnected, reopen -> {
                assertFalse(reopen);
                if (!disconnected) session.identified();
                throw new IOException("Stop");
            }));
        }
    }

    @Test public void resetRequiresTheSameNonemptySerial() {
        assertTrue(BootloaderConnection.sameSerial("90DA72000001", "90-da-72-00-00-01"));
        assertFalse(BootloaderConnection.sameSerial("90DA72000001", "90DA72000002"));
        assertFalse(BootloaderConnection.sameSerial(null, null));
        assertFalse(BootloaderConnection.sameSerial("", ""));
    }
}
