//! Asking Windows and a receiver what a mouse is called
//!
//! Only collects the [`Facts`]; what they mean is decided in the parent
//! module. Everything here may fail, and then a fact is missing.
//!
//! Windows keeps mice for itself, so a mouse is opened without any access
//! rights: that is enough to ask for its strings. The vendor part of a
//! receiver is open to every program, shared with the others that use it.

use super::receiver::{hidpp_collections, paired_devices, Collection, Family, Link, Paired};
use super::{
    bluetooth_device, instance_id, is_bluetooth_device_of, look_up_within, name_from, usb_device,
    usb_model, Facts, Named, Request,
};
use crate::device::{Connection, DeviceInfo};
use std::mem;
use std::ptr;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use winapi::shared::devpkey::{DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_NAME};
use winapi::shared::devpropdef::{DEVPROPKEY, DEVPROPTYPE, DEVPROP_TYPE_STRING};
use winapi::shared::guiddef::GUID;
use winapi::shared::hidpi::{HidP_GetCaps, HIDP_CAPS, HIDP_STATUS_SUCCESS};
use winapi::shared::hidsdi::{
    HidD_FreePreparsedData, HidD_GetHidGuid, HidD_GetManufacturerString, HidD_GetPreparsedData,
    HidD_GetProductString,
};
use winapi::shared::minwindef::{DWORD, FALSE, TRUE, ULONG};
use winapi::shared::winerror::ERROR_IO_PENDING;
use winapi::um::cfgmgr32::{
    CM_Get_Child, CM_Get_DevNode_PropertyW, CM_Get_Device_IDW, CM_Get_Parent, CM_Get_Sibling,
    CM_Locate_DevNodeW, CM_LOCATE_DEVNODE_NORMAL, CR_BUFFER_SMALL, CR_SUCCESS, DEVINST,
    MAX_DEVICE_ID_LEN,
};
use winapi::um::errhandlingapi::GetLastError;
use winapi::um::fileapi::{CreateFileW, ReadFile, WriteFile, OPEN_EXISTING};
use winapi::um::handleapi::{CloseHandle, INVALID_HANDLE_VALUE};
use winapi::um::ioapiset::{CancelIoEx, GetOverlappedResult};
use winapi::um::minwinbase::OVERLAPPED;
use winapi::um::setupapi::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
};
use winapi::um::synchapi::{CreateEventW, ResetEvent, WaitForMultipleObjects, WaitForSingleObject};
use winapi::um::winbase::{FILE_FLAG_OVERLAPPED, WAIT_OBJECT_0};
use winapi::um::winnt::{
    BOOLEAN, FILE_SHARE_READ, FILE_SHARE_WRITE, GENERIC_READ, GENERIC_WRITE, HANDLE, PVOID,
};

/// Properties of a Bluetooth Low Energy service, from its device information
/// (propkey.h: PKEY_DeviceInterface_Bluetooth_Manufacturer and _ModelNumber).
/// Low Energy mice do not answer when asked for their strings.
const BLUETOOTH_MANUFACTURER: DEVPROPKEY = bluetooth_property(4);
const BLUETOOTH_MODEL_NUMBER: DEVPROPKEY = bluetooth_property(5);

const fn bluetooth_property(pid: ULONG) -> DEVPROPKEY {
    DEVPROPKEY {
        fmtid: GUID {
            Data1: 0x2bd67d8b,
            Data2: 0x8beb,
            Data3: 0x48d5,
            Data4: [0x87, 0xe0, 0x6c, 0xda, 0x34, 0x28, 0x04, 0x0a],
        },
        pid,
    }
}

/// Longest string a device is asked for, in UTF-16 units (USB allows 126,
/// Bluetooth 248).
const MAX_STRING: usize = 256;
/// Device trees are about this deep; the limits only keep a loop finite.
const MAX_PARENTS: usize = 10;
const MAX_SIBLINGS: usize = 1000;
const MAX_INTERFACES: DWORD = 5000;

/// How long sending one report may take.
const SEND_WAIT_MS: DWORD = 500;

/// What the mouse is called, as far as can be found out now. Can take
/// seconds when a driver or a receiver does not answer.
pub fn look_up(request: &Request) -> Named {
    match instance_id(&request.path) {
        Some(instance) => name_from(&request.plain, &facts(request, &instance)),
        None => Named {
            info: request.plain.clone(),
            settled: true,
        },
    }
}

/// The names of these mice (device path and plain name), for the CLI: it
/// asks which one to test and reads none yet.
pub fn look_up_now(mice: Vec<(String, DeviceInfo)>) -> Vec<DeviceInfo> {
    // Enough for several receivers, at 0.6 seconds each
    const LIMIT: Duration = Duration::from_secs(3);
    const AGAIN: &[Duration] = &[Duration::from_millis(300)];
    static UNDER_WAY: AtomicBool = AtomicBool::new(false);

    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            UNDER_WAY.store(false, Ordering::Release);
        }
    }
    // One that hangs in a driver stays the only one
    if UNDER_WAY.swap(true, Ordering::Acquire) {
        return mice.into_iter().map(|(_, plain)| plain).collect();
    }
    let done = Done;
    look_up_within(mice, LIMIT, AGAIN, move |request| {
        let _until_the_thread_ends = &done;
        look_up(request)
    })
}

fn facts(request: &Request, instance: &str) -> Facts {
    let parents = locate(instance).map(parents_of).unwrap_or_default();
    let ids = ids_of(&parents);
    if let Some(family) = request.plain.logitech_receiver() {
        return Facts {
            paired: usb_device(&ids).and_then(|at| ask_receiver(&ids[at], family)),
            ..Facts::default()
        };
    }
    let (manufacturer, product) = strings_of(&request.path);
    let mut facts = Facts {
        manufacturer,
        product,
        ..Facts::default()
    };
    if request.plain.connection == Connection::Bluetooth {
        if let Some(service) = parents.first() {
            let maker = || text_property(service.node, &BLUETOOTH_MANUFACTURER);
            facts.manufacturer = facts.manufacturer.or_else(maker);
            facts.bluetooth_model = text_property(service.node, &BLUETOOTH_MODEL_NUMBER);
        }
        facts.bluetooth_name = bluetooth_device(&ids)
            .map(|at| parents[at].node)
            .or_else(|| classic_bluetooth_device(&parents))
            .and_then(|node| text_property(node, &DEVPKEY_NAME));
    } else if let Some(at) = usb_device(&ids) {
        let description = &DEVPKEY_Device_BusReportedDeviceDesc;
        facts.bus_description = text_property(parents[at].node, description);
    }
    facts
}

// ─── The device tree ────────────────────────────────────────────────────────

/// A device in Windows' tree of devices.
struct Device {
    node: DEVINST,
    /// Its instance ID, e.g. `USB\VID_046D&PID_C548\5&1c2d&0&2`.
    id: String,
}

fn ids_of(devices: &[Device]) -> Vec<String> {
    devices.iter().map(|d| d.id.clone()).collect()
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Text that ends at the first NUL, or where the buffer does.
fn from_wide(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&unit| unit == 0);
    String::from_utf16_lossy(&buffer[..end.unwrap_or(buffer.len())])
}

fn locate(instance: &str) -> Option<DEVINST> {
    let mut id = wide(instance);
    let mut node: DEVINST = 0;
    // SAFETY: `id` ends in NUL and is not written to
    let result =
        unsafe { CM_Locate_DevNodeW(&mut node, id.as_mut_ptr(), CM_LOCATE_DEVNODE_NORMAL) };
    (result == CR_SUCCESS).then_some(node)
}

fn text_property(node: DEVINST, key: &DEVPROPKEY) -> Option<String> {
    let mut kind: DEVPROPTYPE = 0;
    let mut bytes: ULONG = 0;
    // SAFETY: without a buffer only the size is written
    let result =
        unsafe { CM_Get_DevNode_PropertyW(node, key, &mut kind, ptr::null_mut(), &mut bytes, 0) };
    if result != CR_BUFFER_SMALL || kind != DEVPROP_TYPE_STRING {
        return None;
    }
    let mut buffer = vec![0_u16; (bytes as usize).div_ceil(2)];
    // SAFETY: the buffer holds at least `bytes` bytes
    let result = unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            key,
            &mut kind,
            buffer.as_mut_ptr().cast(),
            &mut bytes,
            0,
        )
    };
    (result == CR_SUCCESS && kind == DEVPROP_TYPE_STRING).then(|| from_wide(&buffer))
}

fn device(node: DEVINST) -> Device {
    let mut buffer = [0_u16; MAX_DEVICE_ID_LEN + 1];
    let length = buffer.len() as ULONG;
    // SAFETY: the buffer holds `length` units
    let result = unsafe { CM_Get_Device_IDW(node, buffer.as_mut_ptr(), length, 0) };
    let id = (result == CR_SUCCESS).then(|| from_wide(&buffer));
    Device {
        node,
        id: id.unwrap_or_default(),
    }
}

/// What a device hangs off, the nearest first.
fn parents_of(node: DEVINST) -> Vec<Device> {
    let up = |node: &DEVINST| {
        let mut parent: DEVINST = 0;
        // SAFETY: writes one node
        (unsafe { CM_Get_Parent(&mut parent, *node, 0) } == CR_SUCCESS).then_some(parent)
    };
    std::iter::successors(up(&node), up)
        .take(MAX_PARENTS)
        .map(device)
        .collect()
}

/// The classic Bluetooth device a mouse belongs to. It is not above the
/// mouse in the tree but next to the service that is.
fn classic_bluetooth_device(parents: &[Device]) -> Option<DEVINST> {
    let [service, bus, ..] = parents else {
        return None;
    };
    let mut first: DEVINST = 0;
    // SAFETY: writes one node
    if unsafe { CM_Get_Child(&mut first, bus.node, 0) } != CR_SUCCESS {
        return None;
    }
    let next = |node: &DEVINST| {
        let mut sibling: DEVINST = 0;
        // SAFETY: writes one node
        (unsafe { CM_Get_Sibling(&mut sibling, *node, 0) } == CR_SUCCESS).then_some(sibling)
    };
    std::iter::successors(Some(first), next)
        .take(MAX_SIBLINGS)
        .find(|&node| is_bluetooth_device_of(&service.id, &device(node).id))
}

// ─── HID devices ────────────────────────────────────────────────────────────

/// A handle that is closed when no longer used.
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: only made from handles just opened, and closed once
        unsafe { CloseHandle(self.0) };
    }
}

/// Open a device next to whoever else uses it.
fn open(path: &str, access: DWORD, flags: DWORD) -> Option<Handle> {
    let path = wide(path);
    // SAFETY: `path` ends in NUL
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null_mut(),
            OPEN_EXISTING,
            flags,
            ptr::null_mut(),
        )
    };
    (handle != INVALID_HANDLE_VALUE).then_some(Handle(handle))
}

/// The manufacturer and product strings the device itself holds.
fn strings_of(path: &str) -> (Option<String>, Option<String>) {
    type Ask = unsafe extern "system" fn(HANDLE, PVOID, ULONG) -> BOOLEAN;
    let Some(file) = open(path, 0, 0) else {
        return (None, None);
    };
    let ask = |what: Ask| {
        let mut buffer = [0_u16; MAX_STRING];
        let bytes = mem::size_of_val(&buffer) as ULONG;
        // SAFETY: the buffer holds `bytes` bytes
        let answered = unsafe { what(file.0, buffer.as_mut_ptr().cast(), bytes) } != 0;
        answered.then(|| from_wide(&buffer))
    };
    (ask(HidD_GetManufacturerString), ask(HidD_GetProductString))
}

/// What the collection is for and how long its reports are.
fn capabilities(path: &str) -> Option<HIDP_CAPS> {
    let file = open(path, 0, 0)?;
    let mut data = ptr::null_mut();
    // SAFETY: the preparsed data is used until it is freed, once, below
    unsafe {
        if HidD_GetPreparsedData(file.0, &mut data) == 0 {
            return None;
        }
        let mut caps: HIDP_CAPS = mem::zeroed();
        let result = HidP_GetCaps(data, &mut caps);
        HidD_FreePreparsedData(data);
        (result == HIDP_STATUS_SUCCESS).then_some(caps)
    }
}

/// What `pick` makes of the HID interfaces present now (path and device) of
/// the USB model `model` (`VID_046D&PID_C548`).
fn hid_interfaces<T>(model: &str, mut pick: impl FnMut(String, DEVINST) -> Option<T>) -> Vec<T> {
    struct DeviceSet(HDEVINFO);
    impl Drop for DeviceSet {
        fn drop(&mut self) {
            // SAFETY: made below, destroyed once
            unsafe { SetupDiDestroyDeviceInfoList(self.0) };
        }
    }
    let mut found = Vec::new();
    // SAFETY: every structure is passed with its size and lives through the
    // call; the detail buffer has the size Windows asked for
    unsafe {
        let mut class: GUID = mem::zeroed();
        HidD_GetHidGuid(&mut class);
        let flags = DIGCF_PRESENT | DIGCF_DEVICEINTERFACE;
        let set = SetupDiGetClassDevsW(&class, ptr::null(), ptr::null_mut(), flags);
        if set == INVALID_HANDLE_VALUE {
            return found;
        }
        let set = DeviceSet(set);
        for index in 0..MAX_INTERFACES {
            let mut interface: SP_DEVICE_INTERFACE_DATA = mem::zeroed();
            interface.cbSize = mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as DWORD;
            let none = ptr::null_mut();
            if SetupDiEnumDeviceInterfaces(set.0, none, &class, index, &mut interface) == 0 {
                break;
            }
            let mut bytes: DWORD = 0;
            SetupDiGetDeviceInterfaceDetailW(
                set.0,
                &mut interface,
                ptr::null_mut(),
                0,
                &mut bytes,
                ptr::null_mut(),
            );
            if (bytes as usize) < mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() {
                continue;
            }
            // u32 storage keeps the structure aligned
            let mut buffer = vec![0_u32; (bytes as usize).div_ceil(4)];
            let detail: *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W = buffer.as_mut_ptr().cast();
            (*detail).cbSize = mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as DWORD;
            let mut owner: SP_DEVINFO_DATA = mem::zeroed();
            owner.cbSize = mem::size_of::<SP_DEVINFO_DATA>() as DWORD;
            let got = SetupDiGetDeviceInterfaceDetailW(
                set.0,
                &mut interface,
                detail,
                bytes,
                ptr::null_mut(),
                &mut owner,
            );
            if got == 0 {
                continue;
            }
            // The path fills the buffer after the size field
            let start = mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
            let first: *const u16 = buffer.as_ptr().cast::<u8>().add(start).cast();
            let units = (bytes as usize - start) / mem::size_of::<u16>();
            let path = from_wide(std::slice::from_raw_parts(first, units));
            if path.to_ascii_uppercase().contains(model) {
                found.extend(pick(path, owner.DevInst));
            }
        }
    }
    found
}

/// Ask the receiver with the instance ID `receiver` what is paired with it:
/// this very one, as two of a kind can be plugged in.
fn ask_receiver(receiver: &str, family: Family) -> Option<Vec<Paired>> {
    if !family.can_be_asked() {
        return None;
    }
    let collections = hid_interfaces(&usb_model(receiver)?, |path, node| {
        let parents = ids_of(&parents_of(node));
        if parents.get(usb_device(&parents)?)? != receiver {
            return None;
        }
        let caps = capabilities(&path)?;
        Some(Collection {
            path,
            interface: parents[0].clone(),
            usage: (caps.UsagePage, caps.Usage),
            input_length: caps.InputReportByteLength.into(),
            output_length: caps.OutputReportByteLength.into(),
        })
    });
    let (short, long) = hidpp_collections(&collections)?;
    let access = GENERIC_READ | GENERIC_WRITE;
    let mut link = ReceiverLink::new(
        open(&short.path, access, FILE_FLAG_OVERLAPPED)?,
        open(&long.path, access, FILE_FLAG_OVERLAPPED)?,
        short,
        long,
    )?;
    paired_devices(&mut link, family)
}

// ─── Talking to a receiver ──────────────────────────────────────────────────

/// What Windows reads and writes while a transfer is under way.
struct Buffers {
    overlapped: OVERLAPPED,
    report: Vec<u8>,
}

/// Transfers of one report at a time from or to a file, without waiting for
/// them in the call itself.
struct Transfer {
    /// Open for as long as a transfer can be under way.
    file: Rc<Handle>,
    /// Signalled when the transfer has ended.
    ended: Handle,
    /// Behind a raw pointer, as Windows writes to it on its own time; freed
    /// only after the transfer has ended.
    buffers: *mut Buffers,
    under_way: bool,
}

#[derive(Clone, Copy)]
enum Direction {
    Read,
    Write,
}

impl Transfer {
    fn new(file: &Rc<Handle>, length: usize) -> Option<Self> {
        // SAFETY: no name and default security
        let event = unsafe { CreateEventW(ptr::null_mut(), TRUE, FALSE, ptr::null()) };
        if event.is_null() {
            return None;
        }
        Some(Self {
            file: Rc::clone(file),
            ended: Handle(event),
            buffers: Box::into_raw(Box::new(Buffers {
                // SAFETY: all zero is a valid OVERLAPPED
                overlapped: unsafe { mem::zeroed() },
                report: vec![0; length],
            })),
            under_way: false,
        })
    }

    /// Start a transfer: of the next report, or of `report`, filled up with
    /// zeros. False when it could not be started.
    fn start(&mut self, direction: Direction, report: &[u8]) -> bool {
        self.cancel();
        // SAFETY: no transfer is under way, so the buffers are ours; they
        // stay where they are until this one has ended
        unsafe {
            let buffers = &mut *self.buffers;
            buffers.report.fill(0);
            let length = buffers.report.len().min(report.len());
            buffers.report[..length].copy_from_slice(&report[..length]);
            ResetEvent(self.ended.0);
            buffers.overlapped = mem::zeroed();
            buffers.overlapped.hEvent = self.ended.0;
            let bytes = buffers.report.len() as DWORD;
            let data = buffers.report.as_mut_ptr();
            let overlapped = ptr::addr_of_mut!((*self.buffers).overlapped);
            let done = match direction {
                Direction::Read => {
                    ReadFile(self.file.0, data.cast(), bytes, ptr::null_mut(), overlapped)
                }
                Direction::Write => {
                    WriteFile(self.file.0, data.cast(), bytes, ptr::null_mut(), overlapped)
                }
            };
            self.under_way = done != 0 || GetLastError() == ERROR_IO_PENDING;
        }
        self.under_way
    }

    /// Wait for the end of the transfer (at once when it was signalled or
    /// cancelled). The bytes it moved, or None when it failed.
    fn finish(&mut self) -> Option<Vec<u8>> {
        if !mem::take(&mut self.under_way) {
            return None;
        }
        let mut bytes: DWORD = 0;
        // SAFETY: after this call Windows is done with the buffers
        unsafe {
            let overlapped = ptr::addr_of_mut!((*self.buffers).overlapped);
            if GetOverlappedResult(self.file.0, overlapped, &mut bytes, TRUE) == 0 {
                return None;
            }
            let report = &(*self.buffers).report;
            Some(report[..report.len().min(bytes as usize)].to_vec())
        }
    }

    /// End a transfer under way, whatever became of it.
    fn cancel(&mut self) {
        if self.under_way {
            // SAFETY: the transfer was started with this structure
            unsafe { CancelIoEx(self.file.0, ptr::addr_of_mut!((*self.buffers).overlapped)) };
            self.finish();
        }
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.cancel();
        // SAFETY: from Box::into_raw, and no transfer uses it any more
        drop(unsafe { Box::from_raw(self.buffers) });
    }
}

/// A receiver's vendor interface. Windows shows short and long reports as
/// two devices: requests go out on one, and answers come in on both.
struct ReceiverLink {
    out: Transfer,
    incoming: [Transfer; 2],
}

impl ReceiverLink {
    /// `short_file` and `long_file` are open for overlapped use.
    fn new(
        short_file: Handle,
        long_file: Handle,
        short: &Collection,
        long: &Collection,
    ) -> Option<Self> {
        let (short_file, long_file) = (Rc::new(short_file), Rc::new(long_file));
        Some(Self {
            out: Transfer::new(&short_file, short.output_length)?,
            incoming: [
                Transfer::new(&long_file, long.input_length)?,
                Transfer::new(&short_file, short.input_length)?,
            ],
        })
    }
}

impl Link for ReceiverLink {
    fn send(&mut self, report: &[u8; 7]) -> bool {
        if !self.out.start(Direction::Write, report) {
            return false;
        }
        // SAFETY: the event lives as long as the transfer
        let result = unsafe { WaitForSingleObject(self.out.ended.0, SEND_WAIT_MS) };
        if result != WAIT_OBJECT_0 {
            self.out.cancel();
            return false;
        }
        self.out.finish().is_some()
    }

    fn receive(&mut self, wait: Duration) -> Option<Vec<u8>> {
        for transfer in &mut self.incoming {
            // One that has ended but was not taken yet stays as it is
            if !transfer.under_way && !transfer.start(Direction::Read, &[]) {
                return None;
            }
        }
        let events = [self.incoming[0].ended.0, self.incoming[1].ended.0];
        let wait = wait.as_millis().min(60_000) as DWORD;
        // SAFETY: both events live as long as their transfer
        let result =
            unsafe { WaitForMultipleObjects(events.len() as DWORD, events.as_ptr(), FALSE, wait) };
        let at = result.checked_sub(WAIT_OBJECT_0)? as usize;
        self.incoming.get_mut(at)?.finish()
    }
}

/// Pipes take the place of a receiver's two halves: they work in Wine too.
#[cfg(test)]
mod tests {
    use super::super::receiver::name_behind;
    use super::super::receiver::tests::FakeReceiver;
    use super::*;
    use crate::device::windows_device;
    use std::thread;
    use std::time::Instant;
    use winapi::um::namedpipeapi::{CreateNamedPipeW, SetNamedPipeHandleState};
    use winapi::um::winbase::{PIPE_ACCESS_DUPLEX, PIPE_READMODE_MESSAGE, PIPE_TYPE_MESSAGE};

    /// The end of a pipe the receiver holds.
    struct Socket(Handle);
    // SAFETY: a handle may be used from any thread
    unsafe impl Send for Socket {}

    fn pipe(name: &str) -> (Socket, Handle) {
        let path = format!(r"\\.\pipe\mouse-trap-{}-{name}", std::process::id());
        // SAFETY: plain calls with pointers to live values
        unsafe {
            let mut mode = PIPE_READMODE_MESSAGE;
            let server = CreateNamedPipeW(
                wide(&path).as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_MESSAGE | mode,
                1,
                4096,
                4096,
                0,
                ptr::null_mut(),
            );
            assert_ne!(server, INVALID_HANDLE_VALUE);
            let access = GENERIC_READ | GENERIC_WRITE;
            let client = open(&path, access, FILE_FLAG_OVERLAPPED).expect("pipe");
            let none = ptr::null_mut();
            assert_ne!(SetNamedPipeHandleState(client.0, &mut mode, none, none), 0);
            (Socket(Handle(server)), client)
        }
    }

    fn collection(usage: u16, length: usize) -> Collection {
        Collection {
            path: String::new(),
            interface: String::new(),
            usage: (0xff00, usage),
            input_length: length,
            output_length: length,
        }
    }

    /// Serve `receiver` through two pipes until the link is dropped, or up
    /// to `requests` requests.
    fn connect(
        name: &str,
        mut receiver: FakeReceiver,
        requests: usize,
    ) -> (ReceiverLink, thread::JoinHandle<()>) {
        let (short_end, short) = pipe(&format!("{name}-short"));
        let (long_end, long) = pipe(&format!("{name}-long"));
        let served = thread::spawn(move || {
            let (short, long) = (short_end, long_end);
            for _ in 0..requests {
                let mut request = [0_u8; 7];
                let mut bytes: DWORD = 0;
                let (into, count) = (request.as_mut_ptr().cast(), &mut bytes);
                // SAFETY: the buffer has 7 bytes
                let got = unsafe { ReadFile(short.0 .0, into, 7, count, ptr::null_mut()) };
                if got == 0 || bytes != 7 {
                    return;
                }
                receiver.send(&request);
                while let Some(report) = receiver.receive(Duration::ZERO) {
                    let end = if report[0] == 0x11 { &long } else { &short };
                    let length = report.len() as DWORD;
                    let from = report.as_ptr().cast();
                    // SAFETY: `report` holds `length` bytes
                    unsafe { WriteFile(end.0 .0, from, length, &mut bytes, ptr::null_mut()) };
                }
            }
        });
        let halves = (collection(1, 7), collection(2, 20));
        let link = ReceiverLink::new(short, long, &halves.0, &halves.1).expect("link");
        (link, served)
    }

    #[test]
    fn a_receiver_is_asked_on_one_handle_and_answers_on_two() {
        let mut receiver = FakeReceiver::bolt(&[(2, 2, "MX Master 3S"), (3, 1, "MX Keys")]);
        // The mouse moves meanwhile and tells other programs about it
        let mut long = vec![0x11, 1, 0x0e, 0];
        long.resize(20, 1);
        receiver.noise = vec![vec![0x10, 1, 0x41, 0x10, 0x42, 0x34, 0xb0], long];
        let (mut link, served) = connect("answers", receiver, usize::MAX);
        let paired = paired_devices(&mut link, Family::Bolt).expect("answers");
        assert_eq!(name_behind(Family::Bolt, &paired), "MX Master 3S");
        drop(link);
        served.join().unwrap();
    }

    #[test]
    fn a_receiver_that_says_nothing_or_is_pulled_out_is_given_up() {
        // Nothing reads the requests: the pipe takes them, no answer comes
        let (mut link, served) = connect("silent", FakeReceiver::bolt(&[]), 0);
        served.join().unwrap();
        let started = Instant::now();
        assert_eq!(paired_devices(&mut link, Family::Bolt), None);
        assert!(link.receive(Duration::from_millis(20)).is_none());
        drop(link);
        assert!(started.elapsed() < Duration::from_secs(3));

        // It stays connected but keeps quiet; then the link goes while
        // both reads are under way
        let (_short_end, short) = pipe("quiet-short");
        let (_long_end, long) = pipe("quiet-long");
        let halves = (collection(1, 7), collection(2, 20));
        let mut link = ReceiverLink::new(short, long, &halves.0, &halves.1).unwrap();
        let started = Instant::now();
        assert_eq!(paired_devices(&mut link, Family::Bolt), None);
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(1500), "{took:?}");
        assert!(link.incoming.iter().all(|read| read.under_way));
        drop(link);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_mouse_that_is_gone_keeps_its_plain_name() {
        for path in [
            r"\\?\HID#VID_046D&PID_C548&MI_01&Col01#8&2f0d&0&0000#{378de44c-56ef-11d1-bc8c-00a0c91405dd}",
            r"\\?\HID#VID_1532&PID_0084&MI_00#7&2a1b&0&0000#{378de44c-56ef-11d1-bc8c-00a0c91405dd}",
            r"\\?\HID#{00001812-0000-1000-8000-00805f9b34fb}_Dev_VID&02046d_PID&b034_REV&0015_c0e3e4e8fd35&Col01#9&b7&0&0000#{378de44c-56ef-11d1-bc8c-00a0c91405dd}",
            r"\\?\HID#{00001124-0000-1000-8000-00805f9b34fb}_VID&0002046d_PID&b013&Col01#8&1c&4&0000#{378de44c-56ef-11d1-bc8c-00a0c91405dd}",
            r"\\?\ACPI#PNP0F13#4&1&0#{378de44c-56ef-11d1-bc8c-00a0c91405dd}",
            "",
        ] {
            let plain = windows_device(path, 1).info;
            let names = look_up_now(vec![(path.to_string(), plain.clone())]);
            assert_eq!(names, [plain], "{path}");
        }
        assert!(hid_interfaces("VID_FFFF&PID_FFFF", |path, _| Some(path)).is_empty());
    }

    #[test]
    fn the_paths_of_hid_devices_lead_to_the_devices_themselves() {
        // Whatever is there (Wine has a mouse of its own)
        let devices = hid_interfaces("HID", |path, node| {
            let instance = instance_id(&path).unwrap_or_else(|| panic!("{path}"));
            // Wine cannot look devices up by their ID
            assert!(
                locate(&instance).is_none_or(|found| found == node),
                "{path}"
            );
            Some((device(node).id, instance))
        });
        for (id, instance) in &devices {
            assert!(id.eq_ignore_ascii_case(instance), "{id} {instance}");
        }
        println!("{devices:?}");
    }
}
