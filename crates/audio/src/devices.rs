//! Audio endpoint discovery and route metadata (AUD-01, Section 7.4).

use cpal::traits::{DeviceTrait, HostTrait};
use serde::{Deserialize, Serialize};

/// Metadata describing one available input or output audio endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub channels: u16,
    pub default_sample_rate_hz: u32,
    pub likely_bluetooth: bool,
}

/// Snapshot of discovered audio inputs and outputs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeviceInventory {
    pub inputs: Vec<AudioDeviceInfo>,
    pub outputs: Vec<AudioDeviceInfo>,
}

/// Heuristic for flagging likely Bluetooth / wireless high-latency endpoints
/// so the UI can warn the user while still allowing independent USB mic + Bluetooth output (Section 7.4).
#[must_use]
pub fn is_likely_bluetooth_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "bluetooth",
        "airpods",
        "beats",
        "bose",
        "buds",
        "hands-free",
        "wh-1000",
        "wf-1000",
        "jabra",
        "headset",
        "wireless",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

/// Enumerates all available CPAL input and output endpoints without opening streams.
#[must_use]
pub fn enumerate_devices() -> DeviceInventory {
    let host = cpal::default_host();
    let default_in_name = host
        .default_input_device()
        .and_then(|d| d.description().ok().map(|desc| desc.name().to_string()));
    let default_out_name = host
        .default_output_device()
        .and_then(|d| d.description().ok().map(|desc| desc.name().to_string()));

    let mut inputs = Vec::new();
    if let Ok(devs) = host.input_devices() {
        for (idx, dev) in devs.enumerate() {
            let name = dev
                .description()
                .map(|d| d.name().to_string())
                .unwrap_or_else(|_| format!("Input Device {idx}"));
            let cfg = dev.default_input_config().ok();
            let channels = cfg.as_ref().map_or(1, |c| c.channels());
            let sr = cfg.as_ref().map_or(48_000, |c| c.sample_rate());
            let is_default = default_in_name.as_deref() == Some(name.as_str());
            inputs.push(AudioDeviceInfo {
                id: format!("in:{name}"),
                likely_bluetooth: is_likely_bluetooth_name(&name),
                name,
                is_default,
                channels,
                default_sample_rate_hz: sr,
            });
        }
    }

    let mut outputs = Vec::new();
    if let Ok(devs) = host.output_devices() {
        for (idx, dev) in devs.enumerate() {
            let name = dev
                .description()
                .map(|d| d.name().to_string())
                .unwrap_or_else(|_| format!("Output Device {idx}"));
            let cfg = dev.default_output_config().ok();
            let channels = cfg.as_ref().map_or(2, |c| c.channels());
            let sr = cfg.as_ref().map_or(48_000, |c| c.sample_rate());
            let is_default = default_out_name.as_deref() == Some(name.as_str());
            outputs.push(AudioDeviceInfo {
                id: format!("out:{name}"),
                likely_bluetooth: is_likely_bluetooth_name(&name),
                name,
                is_default,
                channels,
                default_sample_rate_hz: sr,
            });
        }
    }

    DeviceInventory { inputs, outputs }
}

pub(crate) fn find_input_device(device_id: Option<&str>) -> Option<cpal::Device> {
    let host = cpal::default_host();
    if let Some(target_id) = device_id
        && let Ok(devs) = host.input_devices()
    {
        for dev in devs {
            if let Ok(desc) = dev.description()
                && format!("in:{}", desc.name()) == target_id
            {
                return Some(dev);
            }
        }
    }
    host.default_input_device()
}

pub(crate) fn find_output_device(device_id: Option<&str>) -> Option<cpal::Device> {
    let host = cpal::default_host();
    if let Some(target_id) = device_id
        && let Ok(devs) = host.output_devices()
    {
        for dev in devs {
            if let Ok(desc) = dev.description()
                && format!("out:{}", desc.name()) == target_id
            {
                return Some(dev);
            }
        }
    }
    host.default_output_device()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_bluetooth_and_leaves_wired_interfaces_unflagged() {
        assert!(is_likely_bluetooth_name("AirPods Pro"));
        assert!(is_likely_bluetooth_name("Sony WH-1000XM5 Bluetooth"));
        assert!(!is_likely_bluetooth_name("Scarlett 2i2 USB"));
        assert!(!is_likely_bluetooth_name("External Headphones"));
    }
}
