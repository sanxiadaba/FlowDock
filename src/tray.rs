//! 托盘图标：运行时拼一张带 alpha 的 ICO，不依赖外部资源文件。

use windows::core::Result;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::win32::WM_TRAY;

const ICON_SIZE: usize = 32;

pub fn install(hwnd: HWND) -> HICON {
    let icon = match make_icon() {
        Ok(h) => h,
        Err(e) => {
            crate::gfx::log(&format!("make_icon failed: {e:?}"));
            HICON::default()
        }
    };
    add(hwnd, icon);
    icon
}

/// 用已有 HICON 重新注册托盘图标（Explorer 重启后 TaskbarCreated 用到）。
/// 不在这里新建图标，避免重复 install 造成 HICON 泄漏。
pub fn add(hwnd: HWND, icon: HICON) {
    unsafe {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: icon,
            ..Default::default()
        };
        set_tip(&mut nid.szTip, "FlowDock · 流量浮窗");
        if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
            crate::gfx::log("NIM_ADD failed");
        }
    }
}

pub fn remove(hwnd: HWND) {
    unsafe {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn set_tip(buf: &mut [u16; 128], s: &str) {
    let utf16: Vec<u16> = s.encode_utf16().take(127).collect();
    buf[..utf16.len()].copy_from_slice(&utf16);
}

/// 生成 32×32、32bpp 带 alpha 的图标。
///
/// 在内存里拼一张带 alpha 的完整 ICO（ICONDIR + ICONDIRENTRY +
/// BITMAPINFOHEADER + 自下而上的 BGRA 像素 + 全 0 的 AND 掩码），
/// 写到临时文件后用 LoadImageW(LR_LOADFROMFILE) 加载——走 Windows 自己的
/// ICO 解析器，托盘里一定能正确画出 alpha 图标。
fn make_icon() -> Result<HICON> {
    let n = ICON_SIZE; // 32
    let half = n as f32 / 2.0;
    let inset = 2.0f32;
    let radius = 8.0f32;
    let straight = half - inset - radius;

    // 自上而下算出 BGRA 像素，写 ICO 时再翻成自下而上。
    let mut rows: Vec<[u8; 4]> = Vec::with_capacity(n * n);
    for y in 0..n {
        for x in 0..n {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let dx = (fx - half).abs() - straight;
            let dy = (fy - half).abs() - straight;
            let dist = if dx > 0.0 && dy > 0.0 {
                (dx * dx + dy * dy).sqrt() - radius
            } else {
                dx.max(dy) - radius
            };
            let a = (0.5 - dist).clamp(0.0, 1.0);
            let t = ((fx / n as f32) * 0.35 + (fy / n as f32) * 0.65).clamp(0.0, 1.0);
            let r = 255.0 * (1.0 - t) + 52.0 * t;
            let g = 159.0 * (1.0 - t) + 199.0 * t;
            let b = 10.0 * (1.0 - t) + 89.0 * t;
            rows.push([
                b.round() as u8,
                g.round() as u8,
                r.round() as u8,
                (a * 255.0).round() as u8,
            ]);
        }
    }

    let and_row = ((n + 31) / 32) * 4; // 1bpp，每行按 4 字节对齐：32px -> 4 字节
    let dib_size = 40 + n * n * 4 + and_row * n;
    // 完整 ICO 文件：ICONDIR + ICONDIRENTRY + 资源体
    let mut ico = Vec::with_capacity(6 + 16 + dib_size);
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    ico.extend_from_slice(&1u16.to_le_bytes()); // count
    ico.push(n as u8);
    ico.push(n as u8);
    ico.push(0);
    ico.push(0);
    ico.extend_from_slice(&1u16.to_le_bytes()); // planes
    ico.extend_from_slice(&32u16.to_le_bytes()); // bit count
    ico.extend_from_slice(&(dib_size as u32).to_le_bytes());
    ico.extend_from_slice(&22u32.to_le_bytes()); // 资源体偏移

    let mut dib = Vec::with_capacity(dib_size);

    // BITMAPINFOHEADER：ICO 里的高度是颜色位图+掩码的两倍
    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&(n as i32).to_le_bytes()); // biWidth
    dib.extend_from_slice(&((n * 2) as i32).to_le_bytes()); // biHeight
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    dib.extend_from_slice(&((n * n * 4) as u32).to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // BGRA 像素，自下而上
    for y in (0..n).rev() {
        for x in 0..n {
            dib.extend_from_slice(&rows[y * n + x]);
        }
    }
    // AND 掩码全 0：32bpp 图标的透明完全由 alpha 决定
    dib.extend(std::iter::repeat(0u8).take(and_row * n));
    ico.extend_from_slice(&dib);

    // 交给 Windows 自己的 ICO 解析器加载，避免 CreateIconFromResourceEx
    // 得到的句柄在托盘里被画成空白。
    let path = std::env::temp_dir().join("flowdock_tray.ico");
    std::fs::write(&path, &ico).map_err(|_| windows::core::Error::from(windows::core::HRESULT::from_win32(5)))?;
    let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let h = LoadImageW(
            None,
            windows::core::PCWSTR(wide.as_ptr()),
            IMAGE_ICON,
            ICON_SIZE as i32,
            ICON_SIZE as i32,
            LR_LOADFROMFILE,
        )?;
        Ok(HICON(h.0))
    }
}
