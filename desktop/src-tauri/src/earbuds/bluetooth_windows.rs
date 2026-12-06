#[cfg(not(windows))]
compile_error!("The Crowkey earbud listener is Windows-only.");

#[cfg(windows)]
mod windows {
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::Devices::Bluetooth::{
        BluetoothFindDeviceClose, BluetoothFindFirstDevice, BluetoothFindNextDevice,
        BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, AF_BTH, BTHPROTO_RFCOMM,
        SOCKADDR_BTH,
    };
    use windows_sys::Win32::Networking::WinSock::{
        closesocket, connect, recv, send, setsockopt, socket, WSAGetLastError, WSAStartup,
        INVALID_SOCKET, SOCKADDR, SOCK_STREAM, WSADATA, WSAETIMEDOUT,
    };
    use windows_sys::core::GUID;

    pub(crate) struct BluetoothStream {
        socket: usize,
    }

    impl Drop for BluetoothStream {
        fn drop(&mut self) {
            unsafe {
                closesocket(self.socket);
            }
        }
    }

    impl BluetoothStream {
        pub(crate) fn send_all(&mut self, bytes: &[u8]) -> Result<(), String> {
            let sent = unsafe {
                send(self.socket, bytes.as_ptr(), bytes.len() as i32, 0)
            };
            if sent == bytes.len() as i32 {
                Ok(())
            } else {
                Err(last_error("Bluetooth send"))
            }
        }

        pub(crate) fn receive(&mut self, buffer: &mut [u8]) -> Result<usize, String> {
            let received = unsafe {
                recv(self.socket, buffer.as_mut_ptr(), buffer.len() as i32, 0)
            };
            if received > 0 {
                Ok(received as usize)
            } else if received == 0 {
                Err("Bluetooth socket closed".to_string())
            } else if unsafe { WSAGetLastError() } == WSAETIMEDOUT {
                Ok(0)
            } else {
                Err(last_error("Bluetooth receive"))
            }
        }
    }

    pub(crate) fn connect_to_paired_buds() -> Result<BluetoothStream, String> {
        initialize_winsock()?;
        let devices = paired_devices()?;
        if devices.is_empty() {
            return Err("No paired Bluetooth devices found".to_string());
        }

        let mut last_error = "No RFCOMM connection attempt made".to_string();
        for device in devices {
            for uuid in [
                0x0000079A_D102_11E1_9B23_00025B00A5A5u128,
                0x00001107_D102_11E1_9B23_00025B00A5A5u128,
            ] {
                match connect_uuid(device.address, uuid) {
                    Ok(stream) => {
                        println!("Connected to paired Bluetooth device: {}", device.name);
                        return Ok(stream);
                    }
                    Err(error) => last_error = format!("{}: {error}", device.name),
                }
            }
        }
        Err(last_error)
    }

    #[derive(Debug)]
    struct PairedDevice {
        address: u64,
        name: String,
    }

    fn paired_devices() -> Result<Vec<PairedDevice>, String> {
        let mut search: BLUETOOTH_DEVICE_SEARCH_PARAMS = unsafe { zeroed() };
        search.dwSize = size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32;
        search.fReturnAuthenticated = 1;
        search.fReturnRemembered = 1;
        search.fReturnConnected = 0;

        let mut info: BLUETOOTH_DEVICE_INFO = unsafe { zeroed() };
        info.dwSize = size_of::<BLUETOOTH_DEVICE_INFO>() as u32;
        let handle = unsafe { BluetoothFindFirstDevice(&search, &mut info) };
        if handle.is_null() {
            return Ok(Vec::new());
        }

        let mut devices = Vec::new();
        loop {
            let name_length = info.szName.iter().position(|value| *value == 0).unwrap_or(info.szName.len());
            devices.push(PairedDevice {
                address: unsafe { info.Address.Anonymous.ullLong },
                name: String::from_utf16_lossy(&info.szName[..name_length]),
            });
            if unsafe { BluetoothFindNextDevice(handle, &mut info) } == 0 {
                break;
            }
        }
        unsafe {
            BluetoothFindDeviceClose(handle);
        }
        Ok(devices)
    }

    fn connect_uuid(address: u64, uuid: u128) -> Result<BluetoothStream, String> {
        let socket = unsafe { socket(AF_BTH as i32, SOCK_STREAM, BTHPROTO_RFCOMM as i32) };
        if socket == INVALID_SOCKET {
            return Err(last_error("Bluetooth socket"));
        }

        let mut address_data: SOCKADDR_BTH = unsafe { zeroed() };
        address_data.addressFamily = AF_BTH;
        address_data.btAddr = address;
        address_data.serviceClassId = GUID::from_u128(uuid);
        let result = unsafe {
            connect(
                socket,
                &address_data as *const SOCKADDR_BTH as *const SOCKADDR,
                size_of::<SOCKADDR_BTH>() as i32,
            )
        };
        if result != 0 {
            unsafe {
                closesocket(socket);
            }
            return Err(last_error("Bluetooth RFCOMM connect"));
        }

        let timeout_millis = 50i32;
        unsafe {
            setsockopt(
                socket,
                0xFFFF,
                0x1006,
                &timeout_millis as *const i32 as *const u8,
                size_of::<i32>() as i32,
            );
        }
        Ok(BluetoothStream { socket })
    }

    fn initialize_winsock() -> Result<(), String> {
        let mut data: WSADATA = unsafe { zeroed() };
        let result = unsafe { WSAStartup(0x0202, &mut data) };
        if result == 0 {
            Ok(())
        } else {
            Err(format!("WSAStartup failed with code {result}"))
        }
    }

    fn last_error(operation: &str) -> String {
        let code = unsafe { WSAGetLastError() };
        format!("{operation} failed with Winsock error {code}")
    }
}

#[cfg(windows)]
pub(crate) use windows::connect_to_paired_buds;
