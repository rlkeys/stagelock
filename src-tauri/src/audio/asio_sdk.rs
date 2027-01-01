//! Parts of the ASIO SDK that `asio-sys` links into the app but does not expose.

use std::ffi::c_char;

use windows_sys::Win32::Globalization::{CP_ACP, MultiByteToWideChar};

/// `ASE_OK` and `ASE_SUCCESS`.
const SUCCESS: [i32; 2] = [0, 0x3f48_47a0];

#[repr(C)]
struct ChannelInfo {
    channel: i32,
    is_input: i32,
    is_active: i32,
    group: i32,
    sample_type: i32,
    name: [c_char; 32],
}

unsafe extern "C" {
    #[link_name = "ASIOGetChannelInfo"]
    fn asio_get_channel_info(info: *mut ChannelInfo) -> i32;
    #[link_name = "ASIOControlPanel"]
    fn asio_control_panel() -> i32;
}

/// Name the driver gives to an output. Empty without one.
pub fn output_name(_loaded: &asio_sys::Driver, output: u16) -> String {
    let mut info = ChannelInfo {
        channel: output.into(),
        is_input: 0,
        is_active: 0,
        group: 0,
        sample_type: 0,
        name: [0; 32],
    };
    // SAFETY: a driver is loaded, and `info` has the layout of the SDK for 64 bits.
    if !SUCCESS.contains(&unsafe { asio_get_channel_info(&mut info) }) {
        return String::new();
    }
    decode(&info.name.map(|byte| byte as u8))
}

/// Opens the panel of the driver that is loaded. Some drivers only return when it is closed. False
/// if the driver refused or there is none.
pub fn open_panel() -> bool {
    // SAFETY: the SDK itself checks whether a driver is loaded.
    SUCCESS.contains(&unsafe { asio_control_panel() })
}

/// Drivers use the code page of Windows. The terminator may be missing in a name that fills it all.
fn decode(name: &[u8]) -> String {
    let name = name.split(|&byte| byte == 0).next().unwrap_or_default();
    // No code page takes more UTF-16 units than bytes.
    let mut wide = [0_u16; 32];
    // SAFETY: both lengths are the ones of the slices. An empty name only makes the call fail.
    let length = unsafe {
        MultiByteToWideChar(
            CP_ACP,
            0,
            name.as_ptr(),
            name.len().min(wide.len()) as i32,
            wide.as_mut_ptr(),
            wide.len() as i32,
        )
    };
    let wide = wide.get(..length.max(0) as usize).unwrap_or_default();
    String::from_utf16_lossy(wide).trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_names_end_at_the_terminator_or_at_the_last_byte() {
        assert_eq!(decode(b" Phones L \0garbage"), "Phones L");
        assert_eq!(decode(&[b'x'; 32]), "x".repeat(32));
        assert_eq!(decode(&[0; 32]), "");
    }
}
