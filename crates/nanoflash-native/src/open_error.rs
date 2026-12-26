//! Why a serial port does not open, and what the user can do about it.
//!
//! `serialport` gives one kind, `NoDevice`, to a port that another program holds: `EBUSY` of
//! `TIOCEXCL` and `EWOULDBLOCK` of its `flock`. On Windows it gives the same kind to a port that
//! is busy (`ERROR_ACCESS_DENIED`) and to a port that does not exist. Only here, at the open, can
//! `NoDevice` mean that; on an open port it means that the device left.

use std::io::ErrorKind;
use std::string::String;

use nanoflash_layout::transport::TransportError;

use crate::{list_ports, serial_error};

/// The error of a port that cannot be opened.
pub(crate) fn open_error(path: &str, error: &serialport::Error) -> TransportError {
    let message = match error.kind() {
        serialport::ErrorKind::NoDevice if cfg!(windows) && !is_listed(path) => absent(path),
        serialport::ErrorKind::NoDevice => busy(path),
        serialport::ErrorKind::Io(ErrorKind::NotFound) => absent(path),
        serialport::ErrorKind::Io(ErrorKind::PermissionDenied) => denied(path),
        _ => return serial_error(path, error),
    };
    TransportError::Io { message }
}

/// Whether the host lists a port named `path`. A list that fails counts as listed.
fn is_listed(path: &str) -> bool {
    match list_ports() {
        Ok(ports) => ports
            .iter()
            .any(|port| port.path.eq_ignore_ascii_case(path)),
        Err(_) => true,
    }
}

fn busy(path: &str) -> String {
    std::format!(
        "{path} is in use by another program: close the serial monitor, the IDE or the service (such as ModemManager) that holds it, then try again"
    )
}

fn absent(path: &str) -> String {
    std::format!(
        "{path} does not exist: check the port name and the cable (some USB cables carry power only), then try again"
    )
}

#[cfg(target_os = "linux")]
fn denied(path: &str) -> String {
    use std::os::unix::fs::MetadataExt;
    let group = std::fs::metadata(path).ok().and_then(|metadata| {
        let groups = std::fs::read_to_string("/etc/group").ok()?;
        group_name(&groups, metadata.gid())
    });
    linux_denied(path, group.as_deref())
}

#[cfg(not(target_os = "linux"))]
fn denied(path: &str) -> String {
    std::format!("{path}: permission denied: check that your user may open the port")
}

/// The name of the group `identifier` in the text of `/etc/group`.
#[cfg(any(target_os = "linux", test))]
fn group_name(groups: &str, identifier: u32) -> Option<String> {
    groups.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let number: u32 = fields.nth(1)?.parse().ok()?;
        (number == identifier).then(|| String::from(name))
    })
}

/// The advice for a port that the group `group` owns. The group `root` is not one to join.
#[cfg(any(target_os = "linux", test))]
fn linux_denied(path: &str, group: Option<&str>) -> String {
    match group.filter(|group| *group != "root") {
        Some(group) => std::format!(
            "{path}: permission denied: join the group \"{group}\" with `sudo usermod -aG {group} \"$USER\"`, then log out and log in again"
        ),
        None => std::format!(
            "{path}: permission denied: give your user access with a udev rule, such as `SUBSYSTEM==\"tty\", SUBSYSTEMS==\"usb\", TAG+=\"uaccess\"` in /etc/udev/rules.d/50-nanoflash.rules, then plug the board in again"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn error(kind: serialport::ErrorKind) -> serialport::Error {
        serialport::Error::new(kind, "system text")
    }

    #[cfg(unix)]
    fn message(kind: serialport::ErrorKind) -> String {
        match open_error("/dev/nanoflash-missing", &error(kind)) {
            TransportError::Io { message } => message,
            other => panic!("unexpected {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn each_cause_has_its_message() {
        assert!(message(serialport::ErrorKind::NoDevice).contains("in use"));
        assert!(message(serialport::ErrorKind::Io(ErrorKind::NotFound)).contains("does not exist"));
        assert!(
            message(serialport::ErrorKind::Io(ErrorKind::PermissionDenied))
                .contains("permission denied")
        );
        assert!(message(serialport::ErrorKind::Unknown).ends_with("system text"));
    }

    #[test]
    fn a_port_that_the_host_does_not_list_is_absent() {
        assert!(!is_listed("nanoflash-missing"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_refused_port_names_its_group_or_a_udev_rule() {
        // Any file has a group: the test program stands for the port.
        let path = std::env::current_exe().expect("the path of the test program");
        let advice = denied(path.to_str().expect("a path in UTF-8"));
        assert!(
            advice.contains("usermod -aG") || advice.contains("udev rule"),
            "{advice}"
        );
    }

    #[test]
    fn the_group_of_a_port_is_named() {
        let groups = "root:x:0:\nbroken line\ndialout:x:20:alice\n";
        assert_eq!(group_name(groups, 20).as_deref(), Some("dialout"));
        assert_eq!(group_name(groups, 21), None);
        let advice = linux_denied("/dev/ttyUSB0", Some("dialout"));
        assert!(advice.contains("usermod -aG dialout \"$USER\""), "{advice}");
        for group in [None, Some("root")] {
            let advice = linux_denied("/dev/ttyUSB0", group);
            assert!(advice.contains("udev rule"), "{advice}");
            assert!(advice.contains("rules.d/50-nanoflash.rules"), "{advice}");
        }
    }
}
