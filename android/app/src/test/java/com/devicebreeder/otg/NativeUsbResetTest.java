package com.devicebreeder.otg;

import org.junit.Test;

import java.io.IOException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertThrows;

public class NativeUsbResetTest {
    @Test public void sendsAtomicDownloadSequenceAndMarksTheResetBeforeTheTrigger() throws IOException {
        List<String> events = new ArrayList<>();
        NativeUsbReset.enter(state -> events.add("state " + state),
                delay -> events.add("delay " + delay), () -> events.add("reset"), 100);

        assertEquals(Arrays.asList("state 0", "delay 100", "state 1", "delay 100",
                "state 3", "reset", "state 2", "delay 100", "state 0", "delay 250"), events);
    }

    @Test public void reportsATransferFailureBeforeClaimingTheResetWasIssued() {
        List<Integer> states = new ArrayList<>();
        assertThrows(NativeUsbReset.ControlTransferException.class, () -> NativeUsbReset.enter(state -> {
            states.add(state);
            if (state == 3) throw new NativeUsbReset.ControlTransferException();
        }, delay -> {}, () -> { throw new AssertionError("Reset was never issued"); }, 100));
        assertEquals(Arrays.asList(0, 1, 3), states);
    }

    @Test public void returnsToNormalBootWithDownloadFlagCleared() throws IOException {
        List<Integer> states = new ArrayList<>();
        NativeUsbReset.bootFromFlash(states::add, delay -> assertEquals(100, delay));
        assertEquals(Arrays.asList(0, 2, 0), states);
    }
}
