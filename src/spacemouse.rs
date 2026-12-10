use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::Path,
    sync::mpsc::{self, Receiver, Sender, TryRecvError, TrySendError},
    thread,
    time::{Duration, Instant},
};

use eframe::egui;

const COMPACT_ID: &str = "HID_ID=0003:0000256F:0000C635";
const DEGREES_PER_COUNT: f64 = 0.003;
const DEAD_ZONE: i32 = 8;

struct Rotation {
    time: Instant,
    yaw_degrees: f64,
    pitch_degrees: f64,
}

pub struct SpaceMouse {
    rotations: Receiver<Rotation>,
    _stop: Sender<()>,
}

impl SpaceMouse {
    pub fn start(ctx: egui::Context) -> Option<Self> {
        let (send, rotations) = mpsc::sync_channel(16);
        let (stop, stopped) = mpsc::channel();
        thread::Builder::new()
            .name("spacemouse".into())
            .spawn(move || {
                while matches!(stopped.try_recv(), Err(TryRecvError::Empty)) {
                    if let Some(mut device) = open_compact() {
                        while matches!(stopped.try_recv(), Err(TryRecvError::Empty)) {
                            match read_rotation(&mut device) {
                                Ok(Some(rotation)) => match send.try_send(rotation) {
                                    Ok(()) => ctx.request_repaint(),
                                    Err(TrySendError::Full(_)) => (),
                                    Err(TrySendError::Disconnected(_)) => return,
                                },
                                Ok(None) => (),
                                Err(_) => break,
                            }
                        }
                    }
                    if stopped.recv_timeout(Duration::from_secs(1))
                        != Err(mpsc::RecvTimeoutError::Timeout)
                    {
                        return;
                    }
                }
            })
            .ok()?;
        Some(Self {
            rotations,
            _stop: stop,
        })
    }

    pub fn take_rotation(&self) -> (f64, f64) {
        self.rotations
            .try_iter()
            .filter(|rotation| rotation.time.elapsed() < Duration::from_millis(100))
            .fold((0.0, 0.0), |(yaw, pitch), rotation| {
                (
                    yaw + rotation.yaw_degrees,
                    pitch + rotation.pitch_degrees.to_radians(),
                )
            })
    }
}

fn open_compact() -> Option<File> {
    fs::read_dir("/sys/class/hidraw")
        .ok()?
        .flatten()
        .find_map(|entry| {
            let metadata = entry.path().join("device/uevent");
            let is_compact = || {
                fs::read_to_string(&metadata)
                    .is_ok_and(|fields| fields.lines().any(|line| line == COMPACT_ID))
            };
            if !is_compact() {
                return None;
            }
            let device = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(Path::new("/dev").join(entry.file_name()))
                .ok()?;
            is_compact().then_some(device)
        })
}

fn read_rotation(device: &mut File) -> io::Result<Option<Rotation>> {
    let mut poll_fd = libc::pollfd {
        fd: device.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // The fd is borrowed from the live File, and poll writes to this one struct.
    match unsafe { libc::poll(&mut poll_fd, 1, 250) } {
        0 => return Ok(None),
        -1 => {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::Interrupted {
                Ok(None)
            } else {
                Err(error)
            };
        }
        _ => (),
    }
    let mut report = [0; 64];
    match device.read(&mut report) {
        Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
        Ok(count) => Ok(decode_rotation(&report[..count])),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn decode_rotation(report: &[u8]) -> Option<Rotation> {
    // Compact report 2 contains signed little-endian rotation about X, Y, and Z.
    let [2, x_low, x_high, _, _, z_low, z_high] = *report else {
        return None;
    };
    let scale = |raw: i16| {
        let raw = i32::from(raw);
        f64::from(raw.signum() * (raw.abs() - DEAD_ZONE).max(0)) * DEGREES_PER_COUNT
    };
    let pitch_degrees = -scale(i16::from_le_bytes([x_low, x_high]));
    let yaw_degrees = -scale(i16::from_le_bytes([z_low, z_high]));
    (yaw_degrees != 0.0 || pitch_degrees != 0.0).then(|| Rotation {
        time: Instant::now(),
        yaw_degrees,
        pitch_degrees,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_reports_map_twist_and_tilt_to_signed_orbit_motion() {
        let motion = decode_rotation(&[2, 0x9c, 0xff, 0, 0, 108, 0]).unwrap();
        assert_eq!(motion.pitch_degrees, 92.0 * DEGREES_PER_COUNT);
        assert_eq!(motion.yaw_degrees, -100.0 * DEGREES_PER_COUNT);
        assert!(decode_rotation(&[2, 2, 0, 100, 0, 7, 0]).is_none());
        assert!(decode_rotation(&[1, 100, 0, 0, 0, 100, 0]).is_none());
        assert!(decode_rotation(&[3, 1, 0]).is_none());
    }
}
