//! Draws outlined text into a per-pixel-alpha layered window.

use std::mem::{size_of, zeroed};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};
use windows_sys::core::w;

pub struct Style {
    pub px: i32,
    pub color: COLORREF,
    pub opacity: u8,

    // A translucent box around the text, shown while the overlay is being moved.
    pub backdrop: bool,
}

/// Renders `text` and shows it so the visible text lands at `place(width, height)`.
/// Returns the text's screen rect, which excludes the backdrop.
pub fn draw(
    hwnd: HWND,
    text: &str,
    style: &Style,
    place: impl FnOnce(i32, i32) -> (i32, i32),
) -> RECT {
    let text: Vec<u16> = text.encode_utf16().collect();
    let len = text.len() as i32;
    let px = style.px;

    unsafe {
        let screen = GetDC(null_mut());
        let dc = CreateCompatibleDC(screen);
        let font = CreateFontW(
            -px,
            0,
            0,
            0,
            FW_BOLD as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_TT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            ANTIALIASED_QUALITY as u32,
            (DEFAULT_PITCH | FF_DONTCARE) as u32,
            w!("Segoe UI"),
        );
        let old_font = SelectObject(dc, font);

        let mut extent: SIZE = zeroed();
        GetTextExtentPoint32W(dc, text.as_ptr(), len, &mut extent);
        let r = (px / 14).max(1);
        let pad = if style.backdrop { (px / 8).max(3) } else { 0 };
        let origin = r + pad;
        let (width, height) = (extent.cx + 2 * origin, extent.cy + 2 * origin);

        let mut info: BITMAPINFO = zeroed();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;

        let mut bits = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bitmap.is_null() {
            SelectObject(dc, old_font);
            DeleteObject(font);
            DeleteDC(dc);
            ReleaseDC(null_mut(), screen);
            return zeroed();
        }
        let old_bitmap = SelectObject(dc, bitmap);
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (width * height) as usize);
        SetBkMode(dc, TRANSPARENT as i32);

        // Pass 1: white text stamped around a disc gives text-plus-outline coverage.
        SetTextColor(dc, 0x00FF_FFFF);
        for dy in -r..=r {
            for dx in -r..=r {
                if dx * dx + dy * dy <= r * r + r {
                    TextOutW(dc, origin + dx, origin + dy, text.as_ptr(), len);
                }
            }
        }
        GdiFlush();
        let alpha: Vec<u32> = pixels.iter().map(|p| (p >> 8) & 0xFF).collect();

        // Pass 2: colored text on black is already premultiplied; the outline stays black.
        pixels.fill(0);
        SetTextColor(dc, style.color);
        TextOutW(dc, origin, origin, text.as_ptr(), len);
        GdiFlush();
        for (p, a) in pixels.iter_mut().zip(alpha) {
            *p = (*p & 0x00FF_FFFF) | (a << 24);
        }

        // Crop to visible pixels. The font's internal leading leaves empty rows above the digits.
        let (mut x0, mut y0, mut x1, mut y1) = (width, height, 0, 0);
        for (i, p) in pixels.iter().enumerate() {
            if p >> 24 != 0 {
                let (x, y) = (i as i32 % width, i as i32 / width);
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
            }
        }
        if x0 >= x1 {
            (x0, y0, x1, y1) = (origin, origin, origin + 1, origin + 1);
        }

        // The window covers the text crop plus the backdrop padding.
        let (wx0, wy0, wx1, wy1) = (x0 - pad, y0 - pad, x1 + pad, y1 + pad);
        if style.backdrop {
            for y in wy0..wy1 {
                for x in wx0..wx1 {
                    let edge = x == wx0 || y == wy0 || x == wx1 - 1 || y == wy1 - 1;
                    let under = if edge { 0xC0C0_C0C0 } else { 0x9010_1010 };
                    let p = &mut pixels[(y * width + x) as usize];
                    *p = over(*p, under);
                }
            }
        }

        let (tx, ty) = place(x1 - x0, y1 - y0);
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: style.opacity,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(
            hwnd,
            screen,
            &POINT {
                x: tx - pad,
                y: ty - pad,
            },
            &SIZE {
                cx: wx1 - wx0,
                cy: wy1 - wy0,
            },
            dc,
            &POINT { x: wx0, y: wy0 },
            0,
            &blend,
            ULW_ALPHA,
        );

        SelectObject(dc, old_bitmap);
        SelectObject(dc, old_font);
        DeleteObject(bitmap);
        DeleteObject(font);
        DeleteDC(dc);
        ReleaseDC(null_mut(), screen);

        RECT {
            left: tx,
            top: ty,
            right: tx + x1 - x0,
            bottom: ty + y1 - y0,
        }
    }
}

/// Composites premultiplied `top` over premultiplied `under`.
fn over(top: u32, under: u32) -> u32 {
    let keep = 255 - (top >> 24);
    let mut out = 0;
    for shift in [0, 8, 16, 24] {
        let t = (top >> shift) & 0xFF;
        let u = (under >> shift) & 0xFF;
        out |= (t + u * keep / 255) << shift;
    }
    out
}
