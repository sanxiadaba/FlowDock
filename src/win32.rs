//! Win32 底座：分层窗口（per-pixel alpha）+ DIB 表面 + 命中测试。

use std::ffi::c_void;

use windows::core::Result;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_TRAY: u32 = WM_APP + 1;

/// 把当前线程的 LastError 包成 windows::core::Error，供 GDI 句柄校验失败时返回。
fn gdi_error() -> windows::core::Error {
    let code = unsafe { GetLastError().0 };
    windows::core::Error::from_hresult(windows::core::HRESULT::from_win32(code))
}

/// 前台是不是全屏应用（游戏 / 播放器 / 演示），是的话悬浮窗要自动藏起来。
///
/// 两条判据：系统的免打扰状态（`SHQueryUserNotificationState`，Windows 自己就用它
/// 判断“现在别弹通知”），以及前台窗口是否铺满它所在的显示器。
pub fn foreground_fullscreen(own: &[HWND]) -> bool {
    unsafe {
        if let Ok(state) = SHQueryUserNotificationState() {
            if state == QUNS_BUSY
                || state == QUNS_RUNNING_D3D_FULL_SCREEN
                || state == QUNS_PRESENTATION_MODE
            {
                return true;
            }
        }

        let fg = GetForegroundWindow();
        if fg.is_invalid() || own.contains(&fg) {
            return false;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(fg, &mut cls);
        let class = String::from_utf16_lossy(&cls[..n.max(0) as usize]);
        // 桌面 / 任务栏 / 锁屏之类不算
        if matches!(
            class.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
                | "Windows.UI.Core.CoreWindow" | "LockScreen"
        ) {
            return false;
        }
        if IsIconic(fg).as_bool() {
            return false;
        }
        // 最大化的普通窗口不算（它底下还看得见任务栏）
        let style = GetWindowLongW(fg, GWL_STYLE) as u32;
        if style & WS_MAXIMIZE.0 != 0 {
            return false;
        }
        let mut wr = RECT::default();
        if GetWindowRect(fg, &mut wr).is_err() {
            return false;
        }
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        let tol = 2;
        wr.left <= m.left + tol
            && wr.top <= m.top + tol
            && wr.right >= m.right - tol
            && wr.bottom >= m.bottom - tol
    }
}

/// 一块 32bpp 预乘 ARGB 的 DIB 表面，配合 UpdateLayeredWindow 实现圆角+阴影。
pub struct Surface {
    pub w: i32,
    pub h: i32,
    pub dc: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
}

impl Surface {
    pub fn new(w: i32, h: i32) -> Result<Self> {
        unsafe {
            // 登录瞬间显示驱动可能还没就绪，这几个 GDI 调用都可能静默返回
            // NULL/HGDI_ERROR。旧版不校验就把坏句柄传下去，SelectObject 返回
            // HGDI_ERROR 存进 old，Drop 里再传给 GDI32!GdiGetEntry 越界读取，
            // 表现为 0xc0000005 @ GDI32+0x26cc 的闪退。这里逐个校验，失败即
            // 释放已取得的资源并返回 Err，由调用方重试。
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(gdi_error());
            }
            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h; // top-down
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = 0; // BI_RGB

            let mut bits: *mut c_void = std::ptr::null_mut();
            let dib = match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(h) => h,
                Err(e) => {
                    let _ = DeleteDC(dc);
                    return Err(e);
                }
            };
            if dib.is_invalid() {
                let _ = DeleteDC(dc);
                return Err(gdi_error());
            }
            let old = SelectObject(dc, dib.into());
            if old.is_invalid() {
                let _ = DeleteObject(dib.into());
                let _ = DeleteDC(dc);
                return Err(gdi_error());
            }
            Ok(Surface { w, h, dc, dib, old, bits: bits as *mut u32 })
        }
    }

    /// 第 y 行像素的起始指针（BGRA 预乘），截图用。
    pub fn row_ptr(&self, y: i32) -> *const u8 {
        unsafe { (self.bits as *const u8).add((y * self.w * 4) as usize) }
    }

    pub fn present(&self, hwnd: HWND, x: i32, y: i32, alpha: u8) {
        unsafe {
            let pt_dst = POINT { x, y };
            let size = SIZE { cx: self.w, cy: self.h };
            let pt_src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: alpha,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                Some(&pt_dst),
                Some(&size),
                Some(self.dc),
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    /// 顶端像素的 alpha，用于命中测试（阴影区域应当点穿）。
    pub fn alpha_at(&self, x: i32, y: i32) -> u8 {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return 0;
        }
        unsafe {
            let px = *self.bits.add((y * self.w + x) as usize);
            ((px >> 24) & 0xFF) as u8
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            // 每个句柄都可能无效（构造失败路径或部分 GDI 调用在登录阶段失败）。
            // 把无效句柄交给 SelectObject/DeleteObject 会再次触发 GdiGetEntry
            // 越界访问，所以这里逐个校验后再调用。
            if !self.dc.is_invalid() && !self.old.is_invalid() {
                let _ = SelectObject(self.dc, self.old);
            }
            if !self.dib.is_invalid() {
                let _ = DeleteObject(self.dib.into());
            }
            if !self.dc.is_invalid() {
                let _ = DeleteDC(self.dc);
            }
        }
    }
}

/// 主屏 DPI 缩放系数。
pub fn primary_scale() -> f32 {
    unsafe {
        let dc = GetDC(None);
        // 登录阶段 GetDC 可能返回 NULL；不要把空 DC 传给 GetDeviceCaps。
        let dpi = if dc.is_invalid() {
            GetDpiForSystem() as f32
        } else {
            let d = GetDeviceCaps(Some(dc), LOGPIXELSX) as f32;
            ReleaseDC(None, dc);
            d
        };
        (dpi / 96.0).max(1.0)
    }
}

/// 窗口所在显示器的 DPI（PMv2 感知进程里返回真实值）。
pub fn dpi_for_window(hwnd: HWND) -> f32 {
    unsafe { GetDpiForWindow(hwnd) as f32 }
}

pub struct WorkArea {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

pub fn work_area_at(x: i32, y: i32) -> WorkArea {
    unsafe {
        let pt = POINT { x, y };
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut info);
        WorkArea { left: info.rcWork.left, top: info.rcWork.top, right: info.rcWork.right, bottom: info.rcWork.bottom }
    }
}

pub fn cursor_pos() -> (i32, i32) {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}
