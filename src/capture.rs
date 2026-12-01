use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush, DeleteDC, DeleteObject,
    FrameRect, GetDC, ReleaseDC, SelectObject, SetStretchBltMode, StretchBlt, COLORONCOLOR,
    HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};

pub struct ScreenCapturer {
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_obj: HGDIOBJ,
    buf_w: i32,
    buf_h: i32,
}

impl ScreenCapturer {
    pub fn new() -> Self {
        Self {
            mem_dc: HDC::default(),
            bitmap: HBITMAP::default(),
            old_obj: HGDIOBJ::default(),
            buf_w: 0,
            buf_h: 0,
        }
    }

    fn ensure_buffer(&mut self, screen_dc: HDC, width: i32, height: i32) -> bool {
        if width <= 0 || height <= 0 {
            return false;
        }
        if self.mem_dc.0.is_null() {
            unsafe {
                self.mem_dc = CreateCompatibleDC(screen_dc);
            }
            if self.mem_dc.0.is_null() {
                return false;
            }
        }
        if self.buf_w != width || self.buf_h != height || self.bitmap.0.is_null() {
            unsafe {
                if !self.old_obj.0.is_null() {
                    SelectObject(self.mem_dc, self.old_obj);
                    self.old_obj = HGDIOBJ::default();
                }
                if !self.bitmap.0.is_null() {
                    let _ = DeleteObject(self.bitmap);
                    self.bitmap = HBITMAP::default();
                }
                let bmp = CreateCompatibleBitmap(screen_dc, width, height);
                if bmp.0.is_null() {
                    return false;
                }
                self.bitmap = bmp;
                self.old_obj = SelectObject(self.mem_dc, HGDIOBJ(bmp.0));
                self.buf_w = width;
                self.buf_h = height;
            }
        }
        true
    }

    pub fn capture(&mut self, src_rect: RECT, dst_w: i32, dst_h: i32) {
        let src_w = src_rect.right - src_rect.left;
        let src_h = src_rect.bottom - src_rect.top;
        if src_w <= 0 || src_h <= 0 || dst_w <= 0 || dst_h <= 0 {
            return;
        }

        unsafe {
            let screen_dc = GetDC(HWND::default());
            if screen_dc.0.is_null() {
                return;
            }

            if self.ensure_buffer(screen_dc, dst_w, dst_h) {
                if src_w == dst_w && src_h == dst_h {
                    let _ = BitBlt(
                        self.mem_dc,
                        0,
                        0,
                        dst_w,
                        dst_h,
                        screen_dc,
                        src_rect.left,
                        src_rect.top,
                        SRCCOPY,
                    );
                } else {
                    let _ = SetStretchBltMode(self.mem_dc, COLORONCOLOR);
                    let _ = StretchBlt(
                        self.mem_dc,
                        0,
                        0,
                        dst_w,
                        dst_h,
                        screen_dc,
                        src_rect.left,
                        src_rect.top,
                        src_w,
                        src_h,
                        SRCCOPY,
                    );
                }
            }

            ReleaseDC(HWND::default(), screen_dc);
        }
    }

    pub fn paint(&self, target_dc: HDC, dst_w: i32, dst_h: i32, alt_held: bool) {
        if self.mem_dc.0.is_null() || self.bitmap.0.is_null() || self.buf_w <= 0 || self.buf_h <= 0 {
            return;
        }
        unsafe {
            let _ = BitBlt(
                target_dc,
                0,
                0,
                dst_w.min(self.buf_w),
                dst_h.min(self.buf_h),
                self.mem_dc,
                0,
                0,
                SRCCOPY,
            );

            // Draw subtle 1px border normally, or bright 2px cyan border when Alt is held
            let color = if alt_held { 0x00FFB400 } else { 0x00404040 }; // BGR: #00B4FF or #404040
            let brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(color));
            if !brush.0.is_null() {
                let mut rc = RECT {
                    left: 0,
                    top: 0,
                    right: dst_w,
                    bottom: dst_h,
                };
                FrameRect(target_dc, &rc, brush);
                if alt_held && dst_w > 4 && dst_h > 4 {
                    rc.left += 1;
                    rc.top += 1;
                    rc.right -= 1;
                    rc.bottom -= 1;
                    FrameRect(target_dc, &rc, brush);
                }
                let _ = DeleteObject(brush);
            }
        }
    }
}

impl Drop for ScreenCapturer {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_dc.0.is_null() {
                if !self.old_obj.0.is_null() {
                    SelectObject(self.mem_dc, self.old_obj);
                }
                let _ = DeleteDC(self.mem_dc);
            }
            if !self.bitmap.0.is_null() {
                let _ = DeleteObject(self.bitmap);
            }
        }
    }
}
