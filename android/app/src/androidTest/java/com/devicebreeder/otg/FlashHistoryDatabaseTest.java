package com.devicebreeder.otg;

import android.content.Context;

import androidx.test.platform.app.InstrumentationRegistry;

import org.junit.Test;

import static org.junit.Assert.*;

public class FlashHistoryDatabaseTest {
    @Test public void onlyCompletedBoardsAreBlockedAcrossRestarts() {
        Context context = InstrumentationRegistry.getInstrumentation().getTargetContext();
        String database = "history-regression-test.db";
        String mac = "90:DA:72:00:00:01";
        context.deleteDatabase(database);
        try {
            try (FlashHistory history = new FlashHistory(context, database)) {
                history.save(new FlashHistory.Entry(1, mac, "Unknown chip", "Old", false, "Timeout"));
                history.save(new FlashHistory.Entry(2, null, "Unknown chip", "Old", false, "USB"));
                history.save(new FlashHistory.Entry(3, "90:DA:72:00:00:02", "ESP32", "Old", true, "Verified"));
            }
            try (FlashHistory history = new FlashHistory(context, database)) {
                assertFalse(history.hasCompleted("90-da-72-00-00-01"));
                assertFalse(history.hasCompleted(null));
                assertTrue(history.hasCompleted("90da72000002"));
                assertEquals(3, history.recent().size());
                history.save(new FlashHistory.Entry(4, mac, "ESP32-S3", "New", true, "Verified"));
                history.save(new FlashHistory.Entry(5, mac, "Unknown chip", "New", false, "USB"));
                assertTrue(history.hasCompleted("90da72000001"));
                history.clear();
                assertFalse(history.hasCompleted(mac));
            }
        } finally {
            context.deleteDatabase(database);
        }
    }
}
