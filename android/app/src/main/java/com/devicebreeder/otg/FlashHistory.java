package com.devicebreeder.otg;

import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.database.sqlite.SQLiteDatabase;
import android.database.sqlite.SQLiteOpenHelper;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

final class FlashHistory extends SQLiteOpenHelper {
    static final String ALREADY_LOGGED = "Device already flashed successfully. Clear logs to flash it again.";

    static final class Entry {
        final long time;
        final String mac;
        final String chip;
        final String firmware;
        final boolean completed;
        final String detail;

        Entry(long time, String mac, String chip, String firmware, boolean completed, String detail) {
            this.time = time;
            this.mac = mac;
            this.chip = chip;
            this.firmware = firmware;
            this.completed = completed;
            this.detail = detail;
        }
    }

    FlashHistory(Context context) {
        this(context, "flash-history.db");
    }

    FlashHistory(Context context, String databaseName) {
        super(context.getApplicationContext(), databaseName, null, 1);
    }

    @Override public void onCreate(SQLiteDatabase db) {
        db.execSQL("CREATE TABLE results (id INTEGER PRIMARY KEY, time INTEGER NOT NULL, mac TEXT,"
                + " chip TEXT NOT NULL, firmware TEXT NOT NULL, completed INTEGER NOT NULL, detail TEXT NOT NULL)");
    }

    @Override public void onUpgrade(SQLiteDatabase db, int oldVersion, int newVersion) {
        throw new IllegalStateException("Unsupported flash history database version");
    }

    void save(Entry entry) {
        ContentValues fields = new ContentValues();
        fields.put("time", entry.time);
        fields.put("mac", entry.mac);
        fields.put("chip", entry.chip);
        fields.put("firmware", entry.firmware);
        fields.put("completed", entry.completed ? 1 : 0);
        fields.put("detail", entry.detail);
        getWritableDatabase().insertOrThrow("results", null, fields);
    }

    static String macKey(String mac) {
        if (mac == null) return null;
        String key = mac.trim().replace(":", "").replace("-", "").toUpperCase(Locale.ROOT);
        return key.matches("[0-9A-F]{12}") && !key.equals("000000000000") && !key.equals("FFFFFFFFFFFF")
                ? key : null;
    }

    static String displayMac(String mac) {
        String key = macKey(mac);
        if (key == null) return null;
        return key.replaceAll("(..)(?!$)", "$1:");
    }

    boolean hasCompleted(String mac) {
        String key = macKey(mac);
        if (key == null) return false;
        try (Cursor rows = getReadableDatabase().query("results", new String[]{"id"},
                "completed = 1 AND UPPER(REPLACE(REPLACE(TRIM(mac), ':', ''), '-', '')) = ?",
                new String[]{key}, null, null, null, "1")) {
            return rows.moveToFirst();
        }
    }

    void clear() {
        getWritableDatabase().delete("results", null, null);
    }

    List<Entry> recent() {
        List<Entry> entries = new ArrayList<>();
        String[] columns = {"time", "mac", "chip", "firmware", "completed", "detail"};
        try (Cursor rows = getReadableDatabase().query("results", columns, null, null, null, null, "id DESC", "50")) {
            while (rows.moveToNext()) {
                entries.add(new Entry(rows.getLong(0), rows.getString(1), rows.getString(2),
                        rows.getString(3), rows.getInt(4) == 1, rows.getString(5)));
            }
        }
        return entries;
    }
}
