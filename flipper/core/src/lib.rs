//! no_std android auto session core, tls 1.2 server, and c ffi bridge for the
//! flipper zero .fap application.

#![cfg_attr(target_os = "none", no_std)]

extern crate alloc;

pub mod aap_lite;
pub mod crypto;
pub mod pem;
pub mod telemetry;
pub mod tls12;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::slice;
use crypto::{CryptoBackend, KeyKind};
use telemetry::{FlipperSession, TelemetrySnapshot};

/// C callback table supplied by Flipper Zero's mbedtls / RNG glue
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FzCryptoOps {
    pub ctx: *mut c_void,
    pub random: unsafe extern "C" fn(ctx: *mut c_void, out: *mut u8, len: usize) -> i32,
    pub ecdhe_p256_gen: unsafe extern "C" fn(ctx: *mut c_void, priv32: *mut u8, pub65: *mut u8) -> i32,
    pub ecdhe_p256_shared:
        unsafe extern "C" fn(ctx: *mut c_void, priv32: *const u8, peer_pub65: *const u8, shared32: *mut u8) -> i32,
    pub sign_sha256: unsafe extern "C" fn(
        ctx: *mut c_void,
        key_kind: u8,
        key_der: *const u8,
        key_len: usize,
        hash32: *const u8,
        sig_out: *mut u8,
        sig_len: *mut usize,
    ) -> i32,
    pub tx_write: Option<unsafe extern "C" fn(ctx: *mut c_void, data: *const u8, len: usize) -> bool>,
}

pub struct CBackend(FzCryptoOps);

impl CryptoBackend for CBackend {
    fn random(&mut self, out: &mut [u8]) -> Result<(), &'static str> {
        let rc = unsafe { (self.0.random)(self.0.ctx, out.as_mut_ptr(), out.len()) };
        if rc == 0 {
            Ok(())
        } else {
            Err("rng failed")
        }
    }

    fn ecdhe_p256_gen(&mut self) -> Result<([u8; 32], [u8; 65]), &'static str> {
        let (mut priv_key, mut pub_key) = ([0u8; 32], [0u8; 65]);
        let rc = unsafe { (self.0.ecdhe_p256_gen)(self.0.ctx, priv_key.as_mut_ptr(), pub_key.as_mut_ptr()) };
        if rc == 0 {
            Ok((priv_key, pub_key))
        } else {
            Err("ecdhe gen failed")
        }
    }

    fn ecdhe_p256_shared(&mut self, priv_key: &[u8; 32], peer_pub: &[u8; 65]) -> Result<[u8; 32], &'static str> {
        let mut shared = [0u8; 32];
        let rc = unsafe {
            (self.0.ecdhe_p256_shared)(self.0.ctx, priv_key.as_ptr(), peer_pub.as_ptr(), shared.as_mut_ptr())
        };
        if rc == 0 {
            Ok(shared)
        } else {
            Err("ecdhe shared failed")
        }
    }

    fn sign_sha256(&mut self, kind: KeyKind, key_der: &[u8], hash: &[u8; 32]) -> Result<Vec<u8>, &'static str> {
        let mut sig = alloc::vec![0u8; 512];
        let mut sig_len = sig.len();
        let rc = unsafe {
            (self.0.sign_sha256)(
                self.0.ctx,
                kind as u8,
                key_der.as_ptr(),
                key_der.len(),
                hash.as_ptr(),
                sig.as_mut_ptr(),
                &mut sig_len,
            )
        };
        if rc == 0 && sig_len <= sig.len() {
            sig.truncate(sig_len);
            Ok(sig)
        } else {
            Err("signature failed")
        }
    }

    fn tx_write(&mut self, data: &[u8]) -> Option<bool> {
        let cb = self.0.tx_write?;
        Some(unsafe { cb(self.0.ctx, data.as_ptr(), data.len()) })
    }
}

pub struct FzHandle {
    session: FlipperSession<CBackend>,
}

/// create a new session handle; returns null on invalid pem.
///
/// # Safety
/// pointers must be valid for their given byte lengths for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn behead_fz_new(
    ops: *const FzCryptoOps,
    cert_pem: *const u8,
    cert_len: usize,
    key_pem: *const u8,
    key_len: usize,
) -> *mut FzHandle {
    if ops.is_null() || cert_pem.is_null() || key_pem.is_null() {
        return core::ptr::null_mut();
    }
    let cert = unsafe { slice::from_raw_parts(cert_pem, cert_len) };
    let key = unsafe { slice::from_raw_parts(key_pem, key_len) };
    let backend = CBackend(unsafe { *ops });
    match FlipperSession::new(backend, cert, key) {
        Ok(session) => Box::into_raw(Box::new(FzHandle { session })),
        Err(_) => core::ptr::null_mut(),
    }
}

/// free a session handle returned by `behead_fz_new`.
///
/// # Safety
/// `handle` must be null or a live pointer returned by `behead_fz_new`.
#[no_mangle]
pub unsafe extern "C" fn behead_fz_free(handle: *mut FzHandle) {
    if !handle.is_null() {
        drop(unsafe { Box::from_raw(handle) });
    }
}

/// feed received usb bulk bytes and queue outgoing responses. returns 0 on ok, -1 on error.
///
/// # Safety
/// `handle` must be a live handle; non-null `rx`/`splash` buffers must cover their lengths.
#[no_mangle]
pub unsafe extern "C" fn behead_fz_receive(
    handle: *mut FzHandle,
    rx: *const u8,
    rx_len: usize,
    splash: *const u8,
    splash_len: usize,
    now_us: u64,
) -> i32 {
    if handle.is_null() {
        return -1;
    }
    let h = unsafe { &mut *handle };
    let rx_slice = if rx.is_null() || rx_len == 0 { &[] } else { unsafe { slice::from_raw_parts(rx, rx_len) } };
    let sp_slice =
        if splash.is_null() || splash_len == 0 { &[] } else { unsafe { slice::from_raw_parts(splash, splash_len) } };
    let res = h.session.receive(rx_slice, sp_slice, now_us);
    if res.is_ok() {
        0
    } else {
        -1
    }
}

/// return byte length of leading H.264 SPS/PPS parameter sets in `prefix`.
///
/// # Safety
/// `prefix` must be valid for `prefix_len` bytes when non-null.
#[no_mangle]
pub unsafe extern "C" fn behead_fz_h264_config_len(prefix: *const u8, prefix_len: usize) -> usize {
    if prefix.is_null() || prefix_len == 0 {
        return 0;
    }
    let data = unsafe { slice::from_raw_parts(prefix, prefix_len) };
    aap_lite::split_h264_config(data).0.len()
}

/// return true when SPLASH mode is active, video is ready, and a splash frame is due.
///
/// # Safety
/// `handle` must be null or a live handle.
#[no_mangle]
pub unsafe extern "C" fn behead_fz_needs_splash(handle: *const FzHandle) -> bool {
    !handle.is_null() && unsafe { (*handle).session.needs_splash() }
}

/// stream a splash H.264 frame directly from a reader callback without full-file heap buffering.
///
/// # Safety
/// `handle` must be live, `cfg` valid for `cfg_len` bytes when non-null, and `read_cb` valid with `ctx`.
#[no_mangle]
pub unsafe extern "C" fn behead_fz_send_splash_stream(
    handle: *mut FzHandle,
    cfg: *const u8,
    cfg_len: usize,
    pic_len: usize,
    read_cb: Option<unsafe extern "C" fn(ctx: *mut c_void, dst: *mut u8, len: usize) -> usize>,
    ctx: *mut c_void,
    now_us: u64,
) -> i32 {
    if handle.is_null() {
        return 0;
    }
    let Some(cb) = read_cb else {
        return 0;
    };
    let h = unsafe { &mut *handle };
    let cfg_slice = if cfg.is_null() || cfg_len == 0 { &[] } else { unsafe { slice::from_raw_parts(cfg, cfg_len) } };
    i32::from(h.session.send_video_stream(
        cfg_slice,
        pic_len,
        &mut |dst| unsafe { cb(ctx, dst.as_mut_ptr(), dst.len()) },
        now_us,
    ))
}

/// pop up to `max_len` outgoing bytes into `dst`; returns number of bytes copied.
///
/// # Safety
/// `handle` must be a live handle and `dst` writable for `max_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn behead_fz_pop_tx(handle: *mut FzHandle, dst: *mut u8, max_len: usize) -> usize {
    if handle.is_null() || dst.is_null() || max_len == 0 {
        return 0;
    }
    let h = unsafe { &mut *handle };
    let out = unsafe { slice::from_raw_parts_mut(dst, max_len) };
    h.session.pop_output(out)
}

/// copy the current telemetry snapshot into `out`.
///
/// # Safety
/// `handle` and `out` must be valid aligned pointers when non-null.
#[no_mangle]
pub unsafe extern "C" fn behead_fz_snapshot(handle: *const FzHandle, out: *mut TelemetrySnapshot) {
    if !handle.is_null() && !out.is_null() {
        unsafe { *out = (*handle).session.snapshot() };
    }
}

/// return true once the headunit requested shutdown.
///
/// # Safety
/// `handle` must be null or a live handle.
#[no_mangle]
pub unsafe extern "C" fn behead_fz_is_shutdown(handle: *const FzHandle) -> bool {
    if handle.is_null() {
        true
    } else {
        unsafe { (*handle).session.is_shutdown() }
    }
}

/// force the next splash frame to be sent.
///
/// # Safety
/// `handle` must be null or a live handle.
#[no_mangle]
pub unsafe extern "C" fn behead_fz_force_keyframe(handle: *mut FzHandle) {
    if !handle.is_null() {
        unsafe { (*handle).session.request_keyframe() };
    }
}

/// classify an 8-byte usb setup packet using aap::accessory::reply:
/// 0=stall, 1=send_version (writes 2 bytes), 2=receive, 3=start, 4=release.
///
/// # Safety
/// `setup8` must point to 8 readable bytes; `ver_out2` must point to 2 writable bytes when non-null.
#[no_mangle]
pub unsafe extern "C" fn behead_fz_aoa_reply(setup8: *const u8, ver_out2: *mut u8) -> u8 {
    if setup8.is_null() {
        return 0;
    }
    let setup = unsafe { slice::from_raw_parts(setup8, 8) };
    let (code, ver) = aap_lite::aoa_classify(setup);
    if code == 1 && !ver_out2.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(ver.as_ptr(), ver_out2, 2) };
    }
    code
}

#[cfg(target_os = "none")]
mod embedded_runtime {
    use core::alloc::{GlobalAlloc, Layout};
    use core::ffi::c_void;
    use core::panic::PanicInfo;

    extern "C" {
        fn malloc(size: usize) -> *mut c_void;
        fn free(ptr: *mut c_void);
        fn abort() -> !;
    }

    struct FlipperAlloc;

    unsafe impl GlobalAlloc for FlipperAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            unsafe { malloc(layout.size()) as *mut u8 }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
            unsafe { free(ptr as *mut c_void) };
        }
    }

    #[global_allocator]
    static ALLOC: FlipperAlloc = FlipperAlloc;

    #[panic_handler]
    fn panic(_info: &PanicInfo) -> ! {
        unsafe { abort() }
    }
}

#[cfg(test)]
mod ffi_tests {
    #[test]
    fn splash_config_len_splits_annex_b_headers() {
        let sample = [0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x68, 0xce, 0, 0, 0, 1, 0x65, 0x88];
        let cfg_len = unsafe { super::behead_fz_h264_config_len(sample.as_ptr(), sample.len()) };
        assert_eq!(cfg_len, 12);
    }
}
