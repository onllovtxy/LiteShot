use image::{ImageFormat, RgbaImage};
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

pub const CF_DIB_FORMAT: u32 = 8;
pub const CF_UNICODETEXT_FORMAT: u32 = 13;

/// Straight BGRA8 top-down pixel buffer (matches Win32 GDI DIB & Direct2D natively).
#[derive(Clone)]
pub struct ImageBuf {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl ScreenRect {
    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }

    pub fn from_points(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        let left = x0.min(x1);
        let top = y0.min(y1);
        let right = x0.max(x1);
        let bottom = y0.max(y1);
        Self {
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
        }
    }

    pub fn clamp_to(&self, bounds: ScreenRect) -> Self {
        let left = self.x.max(bounds.x);
        let top = self.y.max(bounds.y);
        let right = self.right().min(bounds.right());
        let bottom = self.bottom().min(bounds.bottom());
        Self {
            x: left,
            y: top,
            w: (right - left).max(0),
            h: (bottom - top).max(0),
        }
    }

    pub fn is_valid(&self) -> bool {
        self.w > 0 && self.h > 0
    }
}

pub fn virtual_screen_rect() -> ScreenRect {
    unsafe {
        ScreenRect {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            w: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            h: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

impl ImageBuf {
    #[allow(dead_code)]
    pub fn new_solid(width: u32, height: u32, b: u8, g: u8, r: u8, a: u8) -> Self {
        let mut bgra = Vec::with_capacity((width as usize) * (height as usize) * 4);
        for _ in 0..(width as usize * height as usize) {
            bgra.extend_from_slice(&[b, g, r, a]);
        }
        Self {
            width,
            height,
            bgra,
        }
    }

    pub fn crop(&self, x: u32, y: u32, w: u32, h: u32) -> Self {
        let x0 = x.min(self.width);
        let y0 = y.min(self.height);
        let cw = w.min(self.width.saturating_sub(x0));
        let ch = h.min(self.height.saturating_sub(y0));
        let mut out = vec![0u8; (cw as usize) * (ch as usize) * 4];
        let src_stride = self.width as usize * 4;
        let dst_stride = cw as usize * 4;
        for row in 0..ch as usize {
            let src_off = (y0 as usize + row) * src_stride + x0 as usize * 4;
            let dst_off = row * dst_stride;
            out[dst_off..dst_off + dst_stride]
                .copy_from_slice(&self.bgra[src_off..src_off + dst_stride]);
        }
        Self {
            width: cw,
            height: ch,
            bgra: out,
        }
    }

    pub fn pixel_rgb(&self, x: i32, y: i32) -> (u8, u8, u8) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return (0, 0, 0);
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        (self.bgra[idx + 2], self.bgra[idx + 1], self.bgra[idx])
    }

    /// Downscales by nearest/box sampling to target width, preserving aspect ratio.
    #[allow(dead_code)]
    pub fn scale_to_width(&self, target_w: u32) -> Self {
        if self.width == 0 || self.height == 0 || target_w == 0 {
            return Self {
                width: 0,
                height: 0,
                bgra: Vec::new(),
            };
        }
        let target_h = ((self.height as f64 * target_w as f64) / self.width as f64)
            .round()
            .max(1.0) as u32;
        self.resize_bilinear(target_w, target_h)
    }

    #[allow(dead_code)]
    pub fn resize_bilinear(&self, dst_w: u32, dst_h: u32) -> Self {
        if self.width == 0 || self.height == 0 || dst_w == 0 || dst_h == 0 {
            return Self {
                width: 0,
                height: 0,
                bgra: Vec::new(),
            };
        }
        let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
        let x_ratio = self.width as f32 / dst_w as f32;
        let y_ratio = self.height as f32 / dst_h as f32;
        for dy in 0..dst_h {
            let sy = ((dy as f32 + 0.5) * y_ratio - 0.5).clamp(0.0, (self.height - 1) as f32);
            let y0 = sy.floor() as u32;
            let y1 = (y0 + 1).min(self.height - 1);
            let fy = sy - y0 as f32;
            for dx in 0..dst_w {
                let sx = ((dx as f32 + 0.5) * x_ratio - 0.5).clamp(0.0, (self.width - 1) as f32);
                let x0 = sx.floor() as u32;
                let x1 = (x0 + 1).min(self.width - 1);
                let fx = sx - x0 as f32;

                let i00 = ((y0 * self.width + x0) * 4) as usize;
                let i10 = ((y0 * self.width + x1) * 4) as usize;
                let i01 = ((y1 * self.width + x0) * 4) as usize;
                let i11 = ((y1 * self.width + x1) * 4) as usize;
                let oi = ((dy * dst_w + dx) * 4) as usize;

                for c in 0..4 {
                    let top =
                        self.bgra[i00 + c] as f32 * (1.0 - fx) + self.bgra[i10 + c] as f32 * fx;
                    let bot =
                        self.bgra[i01 + c] as f32 * (1.0 - fx) + self.bgra[i11 + c] as f32 * fx;
                    out[oi + c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        Self {
            width: dst_w,
            height: dst_h,
            bgra: out,
        }
    }

    pub fn save_to_file(&self, path: &Path) -> Result<(), String> {
        let mut rgba = Vec::with_capacity(self.bgra.len());
        for chunk in self.bgra.chunks_exact(4) {
            rgba.push(chunk[2]);
            rgba.push(chunk[1]);
            rgba.push(chunk[0]);
            rgba.push(255);
        }
        let img = RgbaImage::from_raw(self.width, self.height, rgba)
            .ok_or_else(|| "图像尺寸与数据不匹配".to_string())?;
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_else(|| "png".to_string());
        let format = match ext.as_str() {
            "jpg" | "jpeg" => ImageFormat::Jpeg,
            _ => ImageFormat::Png,
        };
        img.save_with_format(path, format)
            .map_err(|e| format!("保存图片失败: {e}"))
    }

    #[allow(dead_code)]
    pub fn to_rgba_vec(&self) -> Vec<u8> {
        let mut rgba = Vec::with_capacity(self.bgra.len());
        for chunk in self.bgra.chunks_exact(4) {
            rgba.push(chunk[2]);
            rgba.push(chunk[1]);
            rgba.push(chunk[0]);
            rgba.push(255);
        }
        rgba
    }

    #[allow(dead_code)]
    pub fn row_bytes(&self) -> usize {
        self.width as usize * 4
    }
}

pub fn capture_virtual_screen() -> Result<(ImageBuf, ScreenRect), String> {
    let rect = virtual_screen_rect();
    let img = capture_rect(rect)?;
    Ok((img, rect))
}

pub fn capture_rect(rect: ScreenRect) -> Result<ImageBuf, String> {
    if !rect.is_valid() {
        return Err("截图区域无效".to_string());
    }
    let w = rect.w;
    let h = rect.h;
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err("无法获取屏幕 DC".to_string());
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            ReleaseDC(None, screen_dc);
            return Err("无法创建内存 DC".to_string());
        }
        let bmp = CreateCompatibleBitmap(screen_dc, w, h);
        if bmp.is_invalid() {
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            return Err("无法创建位图".to_string());
        }
        let old = SelectObject(mem_dc, bmp.into());
        let ok = BitBlt(mem_dc, 0, 0, w, h, Some(screen_dc), rect.x, rect.y, SRCCOPY);
        if ok.is_err() {
            SelectObject(mem_dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            return Err("屏幕截取 BitBlt 失败".to_string());
        }

        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
        let lines = GetDIBits(
            mem_dc,
            bmp,
            0,
            h as u32,
            Some(bgra.as_mut_ptr() as *mut _),
            &mut bi,
            DIB_RGB_COLORS,
        );

        SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);

        if lines == 0 {
            return Err("读取位图像素失败".to_string());
        }
        // Ensure opaque alpha (GDI BitBlt can leave alpha byte 0).
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Ok(ImageBuf {
            width: w as u32,
            height: h as u32,
            bgra,
        })
    }
}

pub fn copy_image_to_clipboard(img: &ImageBuf) -> Result<(), String> {
    if img.width == 0 || img.height == 0 {
        return Err("空图片无法复制".to_string());
    }
    let header_size = std::mem::size_of::<BITMAPINFOHEADER>();
    let row_bytes = img.width as usize * 4;
    let pixel_bytes = row_bytes * img.height as usize;
    let total = header_size + pixel_bytes;

    unsafe {
        if OpenClipboard(None).is_err() {
            return Err("打不开剪贴板".to_string());
        }
        let _ = EmptyClipboard();

        let hmem: HGLOBAL = match GlobalAlloc(GMEM_MOVEABLE, total) {
            Ok(h) => h,
            Err(_) => {
                let _ = CloseClipboard();
                return Err("分配剪贴板内存失败".to_string());
            }
        };
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return Err("锁定剪贴板内存失败".to_string());
        }

        let header = BITMAPINFOHEADER {
            biSize: header_size as u32,
            biWidth: img.width as i32,
            biHeight: img.height as i32, // bottom-up DIB for maximum app compatibility
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: pixel_bytes as u32,
            ..Default::default()
        };
        std::ptr::copy_nonoverlapping(
            &header as *const BITMAPINFOHEADER as *const u8,
            ptr,
            header_size,
        );
        let dst_pixels = ptr.add(header_size);
        for y in 0..img.height as usize {
            let src_y = img.height as usize - 1 - y;
            let src = img.bgra.as_ptr().add(src_y * row_bytes);
            std::ptr::copy_nonoverlapping(src, dst_pixels.add(y * row_bytes), row_bytes);
        }
        let _ = GlobalUnlock(hmem);

        let res = SetClipboardData(CF_DIB_FORMAT, Some(HANDLE(hmem.0)));
        let _ = CloseClipboard();
        res.map_err(|_| "写入剪贴板图片失败".to_string())?;
        Ok(())
    }
}

pub fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = utf16.len() * 2;
    unsafe {
        if OpenClipboard(None).is_err() {
            return Err("打不开剪贴板".to_string());
        }
        let _ = EmptyClipboard();
        let hmem: HGLOBAL = match GlobalAlloc(GMEM_MOVEABLE, bytes) {
            Ok(h) => h,
            Err(_) => {
                let _ = CloseClipboard();
                return Err("分配剪贴板内存失败".to_string());
            }
        };
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return Err("锁定剪贴板内存失败".to_string());
        }
        std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
        let _ = GlobalUnlock(hmem);
        let res = SetClipboardData(CF_UNICODETEXT_FORMAT, Some(HANDLE(hmem.0)));
        let _ = CloseClipboard();
        res.map_err(|_| "写入剪贴板文本失败".to_string())?;
        Ok(())
    }
}

#[allow(dead_code)]
pub fn read_clipboard_text() -> Option<String> {
    unsafe {
        if OpenClipboard(None).is_err() {
            return None;
        }
        let out = (|| {
            let handle = GetClipboardData(CF_UNICODETEXT_FORMAT).ok()?;
            let hmem = HGLOBAL(handle.0);
            let ptr = GlobalLock(hmem) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let pcw = PCWSTR(ptr);
            let s = pcw.to_string().ok();
            let _ = GlobalUnlock(hmem);
            s
        })();
        let _ = CloseClipboard();
        out
    }
}

pub fn default_filename(prefix: &str) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Simple local-time filename via Win32 GetLocalTime
    #[repr(C)]
    struct SystemTimeW {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        millis: u16,
    }
    extern "system" {
        fn GetLocalTime(st: *mut SystemTimeW);
    }
    let mut st = SystemTimeW {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        millis: 0,
    };
    unsafe { GetLocalTime(&mut st) };
    if st.year > 0 {
        format!(
            "{prefix}_{:04}{:02}{:02}_{:02}{:02}{:02}.png",
            st.year, st.month, st.day, st.hour, st.minute, st.second
        )
    } else {
        format!("{prefix}_{secs}.png")
    }
}
