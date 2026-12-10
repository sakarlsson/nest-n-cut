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

use crate::{geometry::xy, viewport::ViewMotion};

const COMPACT_ID: &str = "HID_ID=0003:0000256F:0000C635";
const DEGREES_PER_COUNT: f64 = 0.003;
const PAN_POINTS_PER_COUNT: f64 = 0.018;
const LOG_ZOOM_PER_COUNT: f64 = 0.000075;
const DEAD_ZONE: i32 = 8;

struct MotionReport {
    time: Instant,
    motion: ViewMotion,
}

pub struct SpaceMouse {
    reports: Receiver<MotionReport>,
    _stop: Sender<()>,
}

impl SpaceMouse {
    pub fn start(ctx: egui::Context) -> Option<Self> {
        let (send, reports) = mpsc::sync_channel(16);
        let (stop, stopped) = mpsc::channel();
        thread::Builder::new()
            .name("spacemouse".into())
            .spawn(move || {
                while matches!(stopped.try_recv(), Err(TryRecvError::Empty)) {
                    if let Some(mut device) = open_compact() {
                        while matches!(stopped.try_recv(), Err(TryRecvError::Empty)) {
                            match read_motion(&mut device) {
                                Ok(Some(report)) => match send.try_send(report) {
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
            reports,
            _stop: stop,
        })
    }

    pub fn take_motion(&self) -> ViewMotion {
        let mut motion = ViewMotion::default();
        for report in self
            .reports
            .try_iter()
            .filter(|report| report.time.elapsed() < Duration::from_millis(100))
        {
            motion.pan = motion.pan + report.motion.pan;
            motion.log_zoom += report.motion.log_zoom;
            motion.yaw += report.motion.yaw;
            motion.pitch += report.motion.pitch;
            motion.side_tilt += report.motion.side_tilt;
        }
        motion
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

fn read_motion(device: &mut File) -> io::Result<Option<MotionReport>> {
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
        Ok(count) => Ok(decode_motion(&report[..count]).map(|motion| MotionReport {
            time: Instant::now(),
            motion,
        })),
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

fn decode_motion(report: &[u8]) -> Option<ViewMotion> {
    // The Compact sends separate signed XYZ reports for translation and rotation.
    let [id, x_low, x_high, y_low, y_high, z_low, z_high] = *report else {
        return None;
    };
    let axis = |low, high| {
        let raw = i32::from(i16::from_le_bytes([low, high]));
        raw.signum() * (raw.abs() - DEAD_ZONE).max(0)
    };
    let axes = [
        axis(x_low, x_high),
        axis(y_low, y_high),
        axis(z_low, z_high),
    ];
    if axes == [0; 3] {
        return None;
    }
    let [x, y, z] = axes.map(f64::from);
    match id {
        1 => Some(ViewMotion {
            pan: xy(x, y) * PAN_POINTS_PER_COUNT,
            log_zoom: -z * LOG_ZOOM_PER_COUNT,
            ..Default::default()
        }),
        2 => Some(ViewMotion {
            yaw: -z * DEGREES_PER_COUNT,
            pitch: (-x * DEGREES_PER_COUNT).to_radians(),
            side_tilt: (y * DEGREES_PER_COUNT).to_radians(),
            ..Default::default()
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_reports_combine_all_six_axes_and_ignore_noise() {
        let (send, reports) = mpsc::channel();
        let (stop, _) = mpsc::channel();
        let device = SpaceMouse {
            reports,
            _stop: stop,
        };
        for bytes in [
            [1, 0x9c, 0xff, 108, 0, 0x94, 0xff],
            [2, 0x9c, 0xff, 108, 0, 108, 0],
        ] {
            send.send(MotionReport {
                time: Instant::now(),
                motion: decode_motion(&bytes).unwrap(),
            })
            .unwrap();
        }
        let motion = device.take_motion();
        assert_eq!(motion.pan, xy(-92.0, 100.0) * PAN_POINTS_PER_COUNT);
        assert_eq!(motion.log_zoom, 100.0 * LOG_ZOOM_PER_COUNT);
        assert_eq!(motion.yaw, -100.0 * DEGREES_PER_COUNT);
        assert_eq!(motion.pitch, (92.0 * DEGREES_PER_COUNT).to_radians());
        assert_eq!(motion.side_tilt, (100.0 * DEGREES_PER_COUNT).to_radians());
        assert!(decode_motion(&[1, 2, 0, 0xf8, 0xff, 7, 0]).is_none());
        assert!(decode_motion(&[2, 2, 0, 0xf8, 0xff, 7, 0]).is_none());
        assert!(decode_motion(&[3, 1, 0]).is_none());
    }
}
