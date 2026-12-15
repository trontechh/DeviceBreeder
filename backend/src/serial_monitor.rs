//! A monitor owns exactly one handle. Keep partial lines as bytes until a
//! delimiter or idle timeout so a USB read boundary cannot corrupt UTF-8.
use super::Port;
use anyhow::{Result, bail};
use serialport::SerialPort;
use std::{
    io::{self, Read, Write},
    sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError, TrySendError},
    thread,
    time::{Duration, Instant},
};

pub enum SerialCommand {
    Send(String),
    Close,
}

#[derive(Debug)]
pub enum SerialEvent {
    Opened,
    Line(String),
    Closed(String),
}

const MAX_LINE: usize = 8192;
const IDLE_FLUSH: Duration = Duration::from_millis(250);

#[derive(Default)]
struct Lines {
    pending: Vec<u8>,
    dropped: usize,
}

impl Lines {
    fn append(&mut self, bytes: &[u8], events: &SyncSender<SerialEvent>) -> Result<()> {
        for &byte in bytes {
            if byte == b'\n' {
                if self.pending.last() == Some(&b'\r') {
                    self.pending.pop();
                }
                self.flush(events)?;
            } else {
                if self.pending.len() == MAX_LINE {
                    self.flush(events)?;
                }
                self.pending.push(byte);
            }
        }
        Ok(())
    }

    fn flush(&mut self, events: &SyncSender<SerialEvent>) -> Result<()> {
        let line = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        if self.dropped != 0 {
            let warning = format!(
                "[monitor] Dropped {} lines while the reader was busy.",
                self.dropped
            );
            if events.try_send(SerialEvent::Line(warning)).is_ok() {
                self.dropped = 0;
            }
        }
        match events.try_send(SerialEvent::Line(line)) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => self.dropped = self.dropped.saturating_add(1),
            Err(TrySendError::Disconnected(_)) => bail!("Monitor closed"),
        }
        Ok(())
    }
}

fn run(
    mut serial: impl Read + Write,
    commands: Receiver<SerialCommand>,
    events: &SyncSender<SerialEvent>,
) -> Result<()> {
    events.send(SerialEvent::Opened)?;
    let mut input = [0; 4096];
    let mut lines = Lines::default();
    let mut last_read = Instant::now();
    loop {
        match commands.try_recv() {
            Ok(SerialCommand::Close) | Err(TryRecvError::Disconnected) => {
                if !lines.pending.is_empty() {
                    lines.flush(events)?;
                }
                return Ok(());
            }
            Ok(SerialCommand::Send(line)) => {
                serial.write_all(line.as_bytes())?;
                serial.write_all(b"\n")?;
                serial.flush()?;
            }
            Err(TryRecvError::Empty) => {}
        }
        match serial.read(&mut input) {
            Ok(0) if cfg!(unix) => bail!("USB disconnected"),
            Ok(0) => {}
            Ok(n) => {
                lines.append(&input[..n], events)?;
                last_read = Instant::now();
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e.into()),
        }
        if !lines.pending.is_empty() && last_read.elapsed() >= IDLE_FLUSH {
            lines.flush(events)?;
        }
    }
}

pub fn monitor(port: Port, baud: u32) -> (Sender<SerialCommand>, Receiver<SerialEvent>) {
    let (commands, input) = mpsc::channel();
    let (output, events) = mpsc::sync_channel(256);
    thread::spawn(move || {
        let result: Result<()> = (|| {
            let mut serial = port.open(baud, Duration::from_millis(60))?;
            if port.native_usb() {
                serial.write_data_terminal_ready(true)?;
            }
            run(serial, input, &output)
        })();
        // The handle is released before Closed, so a queued flash can claim it.
        let detail = result
            .map(|()| "Disconnected".into())
            .unwrap_or_else(|error| format!("{error:#}"));
        let _ = output.send(SerialEvent::Closed(detail));
    });
    (commands, events)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffers_utf8_and_crlf_across_reads_and_handles_binary() {
        let (tx, rx) = mpsc::sync_channel(4);
        let mut lines = Lines::default();
        lines.append(b"temp 24\xc2", &tx).unwrap();
        assert!(rx.try_recv().is_err());
        lines.append(b"\xb0C\r", &tx).unwrap();
        lines.append(b"\n\nbad \xff\n", &tx).unwrap();
        for expected in ["temp 24°C", "", "bad �"] {
            assert!(matches!(rx.recv().unwrap(), SerialEvent::Line(s) if s == expected));
        }
    }

    #[test]
    fn bounds_partial_lines_and_reports_backpressure() {
        let (tx, rx) = mpsc::sync_channel(2);
        let mut lines = Lines::default();
        lines.append(&vec![b'a'; MAX_LINE * 4], &tx).unwrap();
        assert_eq!(lines.pending.len(), MAX_LINE);
        assert_eq!(lines.dropped, 1);
        assert_eq!(rx.try_iter().count(), 2);
        lines.append(b"\n", &tx).unwrap();
        assert!(matches!(rx.recv().unwrap(), SerialEvent::Line(s) if s.contains("Dropped 1")));
        assert!(matches!(rx.recv().unwrap(), SerialEvent::Line(s) if s.len() == MAX_LINE));
        drop(rx);
        assert!(lines.append(b"reader gone\n", &tx).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn sends_commands_and_flushes_partial_line_before_closing() {
        use std::os::unix::net::UnixStream;
        let (mut peer, handle) = UnixStream::pair().unwrap();
        let (tx, rx) = mpsc::channel();
        let (events, reader) = mpsc::sync_channel(4);
        tx.send(SerialCommand::Send("ping".into())).unwrap();
        tx.send(SerialCommand::Close).unwrap();
        peer.write_all(b"responding\nready>").unwrap();
        run(handle, rx, &events).unwrap();
        let mut sent = String::new();
        peer.read_to_string(&mut sent).unwrap();
        assert_eq!(sent, "ping\n");
        assert!(matches!(reader.recv().unwrap(), SerialEvent::Opened));
        assert!(matches!(reader.recv().unwrap(), SerialEvent::Line(s) if s == "responding"));
        assert!(matches!(reader.recv().unwrap(), SerialEvent::Line(s) if s == "ready>"));
    }
}
