//! Sender for the Unity Capture DirectShow filter (MIT, github.com/schellingb/UnityCapture),
//! which the installer registers as a camera called "Camera Studio".
//! The layout and object names follow its Source/shared.inl.
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Memory::{MapViewOfFile, OpenFileMappingA, UnmapViewOfFile, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS};
use windows_sys::Win32::System::Threading::{CreateEventA, OpenEventA, OpenMutexW, ReleaseMutex, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE};

const SYNCHRONIZE: u32 = 0x0010_0000;

#[repr(C)]
struct Header {
    max_size: u32,
    width: i32,
    height: i32,
    stride: i32,
    format: i32,
    resize_mode: i32,
    mirror_mode: i32,
    timeout: i32,
}

pub struct Sender {
    mutex: HANDLE,
    want: HANDLE,
    sent: HANDLE,
    file: HANDLE,
    view: *mut Header,
}

impl Sender {
    /// The shared objects are created by the receiving app, so this fails until one opens the camera.
    pub fn open() -> Option<Sender> {
        unsafe {
            let mut s = Sender {
                mutex: OpenMutexW(SYNCHRONIZE, 0, "UnityCapture_Mutx\0".encode_utf16().collect::<Vec<_>>().as_ptr()),
                want: std::ptr::null_mut(),
                sent: std::ptr::null_mut(),
                file: std::ptr::null_mut(),
                view: std::ptr::null_mut(),
            };
            if s.mutex.is_null() {
                return None;
            }
            s.want = CreateEventA(std::ptr::null(), 0, 0, c"UnityCapture_Want".as_ptr().cast());
            s.sent = OpenEventA(EVENT_MODIFY_STATE, 0, c"UnityCapture_Sent".as_ptr().cast());
            s.file = OpenFileMappingA(FILE_MAP_WRITE, 0, c"UnityCapture_Data".as_ptr().cast());
            if s.want.is_null() || s.sent.is_null() || s.file.is_null() {
                return None;
            }
            s.view = MapViewOfFile(s.file, FILE_MAP_WRITE, 0, 0, 0).Value.cast();
            (!s.view.is_null()).then_some(s)
        }
    }

    /// `rgba` is top-down; the filter expects bottom-up rows.
    pub fn send(&mut self, width: usize, height: usize, rgba: &[u8]) {
        let size = width * height * 4;
        if rgba.len() < size {
            return;
        }
        unsafe {
            // Never stall the video loop on a hung receiver.
            if WaitForSingleObject(self.mutex, 30) != 0 {
                return;
            }
            let header = &mut *self.view;
            if header.max_size as usize >= size {
                header.width = width as i32;
                header.height = height as i32;
                header.stride = width as i32; // in pixels
                header.format = 0; // 8-bit RGBA
                header.resize_mode = 1; // scale to whatever the app asked for
                header.mirror_mode = 0;
                header.timeout = 1000;
                let data = self.view.add(1).cast::<u8>();
                for (y, row) in rgba[..size].chunks_exact(width * 4).rev().enumerate() {
                    std::ptr::copy_nonoverlapping(row.as_ptr(), data.add(y * width * 4), width * 4);
                }
            }
            ReleaseMutex(self.mutex);
            SetEvent(self.sent);
        }
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        unsafe {
            if !self.view.is_null() {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.view.cast() });
            }
            for h in [self.mutex, self.want, self.sent, self.file] {
                if !h.is_null() {
                    CloseHandle(h);
                }
            }
        }
    }
}
