package com.devicebreeder.otg;

import org.junit.Test;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNull;

public class FlashHistoryTest {
    @Test public void descriptorAndStoredMacUseTheSameKey() {
        assertEquals(FlashHistory.macKey("90:DA:72:00:00:01"), FlashHistory.macKey("90-da-72-00-00-01"));
        assertEquals("90DA72000001", FlashHistory.macKey("90da72000001"));
        assertEquals("90:DA:72:00:00:01", FlashHistory.displayMac("90da72000001"));
    }

    @Test public void missingAndInvalidAddressesAreNotBoardIdentities() {
        assertNull(FlashHistory.macKey(null));
        assertNull(FlashHistory.macKey("CP2102"));
        assertNull(FlashHistory.macKey("00:00:00:00:00:00"));
        assertNull(FlashHistory.macKey("FF:FF:FF:FF:FF:FF"));
    }
}
