# Factory flashing guide

[DeviceBreeder](../README.md) · [Firmware packages](firmware.md) · [Troubleshooting](../README.md#troubleshooting)

Use one workstation for a batch of identical boards. Keep a single approved build selected for the run. A board's chip family alone cannot tell you whether its wiring, flash layout and application match the product.

## Set up a station

1. Label each cable or fixture position. Connect one board at a time and note which port appears under **Devices**. Match the physical label to that port before loading the station.
2. Use USB data cables and a hub with enough power for all attached boards. Check for stable enumeration with every position occupied. Remove unrelated USB serial equipment.
3. Start with **Auto-flash** off. Choose the approved package, check the version and chip, and review any full-erase warning. Verify one board end to end, including its application startup.
4. Under **Settings**, set **Parallel flashes** to the number of positions you have verified. The allowed range is 1–64, with a default of 4. This is a scheduling limit. Actual throughput depends on the workstation and devices.

## Choose the operating mode

| Mode | Scope | When writing can begin |
| --- | --- | --- |
| **Flash** or **Flash again** | One chosen port | After you click the row action. A deliberate reflash can overwrite a previously completed board. |
| **Flash all ready** | Eligible boards currently connected | After you click the batch action. A waiting job starts as soon as a slot is free. |
| **Auto-flash** | Eligible boards detected for the selected package during this session | As soon as you save the enabled setting, including boards already attached. |

Batch and automatic jobs require a package with an identified chip, an idle ready port, no open monitor and a recognized USB interface. The [USB rules](../backend/src/usb.rs) cover selected Espressif USB Serial/JTAG, CP210x, CH34x/CH91xx and FTDI vendor/product IDs. A supported adapter can be attached to a different product, so check the fixture before arming the station.

DeviceBreeder checks the detected chip and image ranges and verifies writes. Boards with secure boot or flash encryption enabled require their own provisioning process.

## Keep the line moving

![The batch view shows an independent status and progress indicator for each USB port.](screenshots/batch.png)

- **Queued** means the board has a job waiting. Leave it connected. A queued job retains the package and settings selected when it entered the queue.
- **Flashing** means the port is busy. Use the port name to inspect its log. Check the result message before unplugging a board, even when the progress bar reaches 100%.
- **Completed** means the job has finished. For repeat runs, check whether the message reports an already programmed board. Swap a finished unit while the other ports continue working. Let the watcher observe disconnection before attaching the next board to that port.
- **Failed or cancelled** means the board needs attention. Keep it separate from verified units. Check power, the cable, boot mode, port ownership and the selected build. Retry a single unit first. **Retry failed** can start every connected failed board.

**Stop** requests cancellation at the next safe boundary. A chip erase already underway must finish. Treat an interrupted image as incomplete and reflash it before accepting the unit.

### Repeated boards

During the same session, automatic jobs check the firmware fingerprint against previous successful writes. When a known board reappears on another port, its MAC can identify the duplicate before another write. A duplicate skip does not count as a new successful attempt. **Clear history** does not reset the session's duplicate protection. Restarting begins a new session with auto-flash off.

### Change a batch

Stop feeding boards. Let active and queued work finish, turn off **Auto-flash** and save. Disconnect the finished units before selecting the next package. Changing the selected package, stopping the watcher or clearing all devices disarms automatic flashing. Test one board of the next batch before enabling it again.

## Measure throughput

Time a complete trial including loading, verification, unloading and retries. Divide the number of distinct units that passed by elapsed minutes and multiply by 60. In a hypothetical trial, 20 verified boards in 10 minutes would work out to 120 boards per hour.

Increase the parallel limit one step at a time using the same package and board revision. Track failed attempts as well as completed units. If adding ports causes disconnects, retries or a lower verified count per hour, return to the last stable setting and check hub power and cabling.

## Check a board's result

![Example history entries with local time, MAC, chip, port, firmware version and duration.](screenshots/history.png)

Use **History** to search by MAC, firmware, version, chip or port. The date reel filters records by local calendar day. A failure before identification can leave the MAC unavailable. The history contains completed, failed and cancelled attempts and may include repeat flashes of the same board.

Records expire after 24 hours. The service prunes them during operation and on next startup if the workstation was off. Capture any required production records in your own system before expiry. Clearing history removes all records, including entries hidden by filters. Firmware stays in the library.

## USB access

On Linux, check the actual serial node and the groups in your current login session.

```sh
id
ls -l /dev/ttyUSB* /dev/ttyACM*
```

If the device belongs to `dialout` and your account lacks access, an administrator can add your account with `sudo usermod -aG dialout "$USER"`. Sign out and back in, then check `id`. Group names depend on the distribution.

On Windows, check the COM port in Device Manager. On macOS, check for a `/dev/cu.*` device. Close any other terminal, development environment or monitor that has the port open.
