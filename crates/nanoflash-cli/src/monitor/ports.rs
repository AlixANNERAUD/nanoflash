//! How the monitor opens the port it follows, natively and in a replayed session.

use nanoflash::native::{NativePortProvider, NativeSerialPort};
use nanoflash::testing::ReplayProvider;
use nanoflash::transport::{DeviceFilter, Duration, PortProvider, SerialPort, TransportError};

/// The port the monitor follows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MonitorTarget {
    /// The port at this path.
    Path(String),
    /// A port of a device that one of these filters selects.
    Devices(Vec<DeviceFilter>),
}

impl std::fmt::Display for MonitorTarget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MonitorTarget::Path(path) => formatter.write_str(path),
            MonitorTarget::Devices(filters) if filters.is_empty() => {
                formatter.write_str("any device")
            }
            MonitorTarget::Devices(filters) => {
                for (index, filter) in filters.iter().enumerate() {
                    if index > 0 {
                        formatter.write_str(" or ")?;
                    }
                    write!(formatter, "{filter}")?;
                }
                Ok(())
            }
        }
    }
}

/// The ports a monitor can open. The method is named `open_target` because `PortProvider`
/// already has an `open` method.
#[allow(async_fn_in_trait)]
pub trait MonitorPorts: PortProvider {
    /// Tries once to open the port of `target`.
    async fn open_target(
        &mut self,
        target: &MonitorTarget,
        baud_rate: u32,
    ) -> Result<Self::Port, TransportError>;

    /// The name of an open port, for the user.
    fn name(&self, port: &Self::Port, target: &MonitorTarget) -> String;

    /// For a replayed session: `Some(Ok(()))` when the transcript is used up, `Some(Err(_))`
    /// when it expects more. `None` for a real port.
    fn replay(&self) -> Option<Result<(), TransportError>> {
        None
    }
}

impl MonitorPorts for NativePortProvider {
    async fn open_target(
        &mut self,
        target: &MonitorTarget,
        baud_rate: u32,
    ) -> Result<NativeSerialPort, TransportError> {
        match target {
            MonitorTarget::Path(path) => NativeSerialPort::open(path, baud_rate),
            MonitorTarget::Devices(filters) => {
                let mut failure = None;
                for filter in filters {
                    match PortProvider::open(self, filter, baud_rate, Duration::ZERO).await {
                        Ok(port) => return Ok(port),
                        Err(TransportError::NotFound { .. }) => {}
                        Err(error) => failure = Some(error),
                    }
                }
                Err(failure.unwrap_or_else(|| TransportError::NotFound {
                    filter: target.to_string(),
                }))
            }
        }
    }

    fn name(&self, port: &NativeSerialPort, _target: &MonitorTarget) -> String {
        port.path().to_string()
    }
}

impl MonitorPorts for ReplayProvider {
    async fn open_target(
        &mut self,
        target: &MonitorTarget,
        baud_rate: u32,
    ) -> Result<<Self as PortProvider>::Port, TransportError> {
        // A `! reopen` without an identity accepts this filter.
        let any = DeviceFilter {
            vendor: 0,
            product: None,
            serial_number: None,
        };
        let filter = match target {
            MonitorTarget::Devices(filters) => filters.first().unwrap_or(&any),
            MonitorTarget::Path(_) => &any,
        };
        PortProvider::open(self, filter, baud_rate, Duration::ZERO).await
    }

    fn name(&self, port: &<Self as PortProvider>::Port, _target: &MonitorTarget) -> String {
        match port.identity() {
            Some(identity) => format!("{:04x}:{:04x}", identity.vendor, identity.product),
            None => "replay".to_string(),
        }
    }

    fn replay(&self) -> Option<Result<(), TransportError>> {
        Some(self.finish())
    }
}
