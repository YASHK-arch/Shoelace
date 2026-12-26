#[cfg(windows)]
mod win_impl {
    use base64::Engine as _;
    use image::{ImageBuffer, Rgba};
    use std::cell::RefCell;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
        CreatePolygonRgn, CreateRectRgn, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW,
        Ellipse, EndPaint, FillRect, GetDC, GetDIBits, GetStockObject, InvalidateRect, LineTo,
        MoveToEx, Polyline, Rectangle, ReleaseDC, RoundRect, SelectClipRgn, SelectObject,
        SetBkColor, SetBkMode, SetDIBits, SetTextColor, ALTERNATE, BITMAPINFO, BITMAPINFOHEADER,
        BI_RGB, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER, HBITMAP, HDC, NULL_BRUSH,
        OPAQUE, PAINTSTRUCT, PS_DASH, PS_SOLID, SRCCOPY, TRANSPARENT,
    };
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, OpenClipboard,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, RegisterHotKey, ReleaseCapture, SetCapture, UnregisterHotKey,
        MOD_CONTROL, MOD_SHIFT, VK_ESCAPE, VK_RETURN, VK_SPACE, VK_TAB,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow,
        GetMessageW, GetSystemMetrics, GetWindowTextW, LoadCursorW, PostQuitMessage,
        RegisterClassW, SetCursor, SetForegroundWindow, SetProcessDPIAware, SetTimer, ShowWindow,
        TranslateMessage, IDC_ARROW, IDC_CROSS, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW,
        SW_SHOWNOACTIVATE, WM_CREATE, WM_DESTROY, WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR,
        WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
        WS_VISIBLE,
    };

    const CF_UNICODETEXT: u32 = 13;
    const HOTKEY_LASSO: i32 = 1;
    const HOTKEY_BOX: i32 = 2;
    const TIMER_POLL: usize = 101;

    const BAR_W: i32 = 342;
    const BAR_H: i32 = 38;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CaptureMode {
        Box,
        Lasso,
    }

    struct CaptureSession {
        mode: CaptureMode,
        screen_w: i32,
        screen_h: i32,
        rgba: Vec<u8>,
        orig_bitmap: HBITMAP,
        dim_bitmap: HBITMAP,
        dragging: bool,
        confirming: bool,
        accept_rect: RECT,
        reject_rect: RECT,
        points: Vec<(i32, i32)>,
        window_title: String,
    }

    struct OverlayGlobals {
        server_url: String,
        toolbar_hwnd: HWND,
        capture_hwnd: HWND,
        last_target_title: String,
        armed_mode: Option<CaptureMode>,
        tab_was_down: bool,
        capture: Option<CaptureSession>,
    }

    thread_local! {
        static STATE: RefCell<OverlayGlobals> = RefCell::new(OverlayGlobals {
            server_url: "http://127.0.0.1:7458".to_string(),
            toolbar_hwnd: std::ptr::null_mut(),
            capture_hwnd: std::ptr::null_mut(),
            last_target_title: "Desktop Window".to_string(),
            armed_mode: None,
            tab_was_down: false,
            capture: None,
        });
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }

    fn is_tab_pressed() -> bool {
        unsafe { (GetAsyncKeyState(VK_TAB as i32) as u16 & 0x8000) != 0 }
    }

    fn read_window_title(hwnd: HWND) -> String {
        if hwnd.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 512];
        let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if len <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
            .trim()
            .to_string()
    }

    fn read_clipboard_text() -> Option<String> {
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return None;
            }
            let handle = GetClipboardData(CF_UNICODETEXT);
            let result = if !handle.is_null() {
                let ptr = GlobalLock(handle) as *const u16;
                if !ptr.is_null() {
                    let mut len = 0usize;
                    while *ptr.add(len) != 0 && len < 65536 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(ptr, len);
                    let txt = String::from_utf16_lossy(slice);
                    GlobalUnlock(handle);
                    Some(txt)
                } else {
                    None
                }
            } else {
                None
            };
            CloseClipboard();
            result
        }
    }

    fn capture_full_screen() -> Option<(i32, i32, Vec<u8>, HBITMAP, HBITMAP)> {
        unsafe {
            let w = GetSystemMetrics(SM_CXSCREEN);
            let h = GetSystemMetrics(SM_CYSCREEN);
            if w <= 0 || h <= 0 {
                return None;
            }
            let screen_dc = GetDC(std::ptr::null_mut());
            let mem_dc = CreateCompatibleDC(screen_dc);
            let orig_bmp = CreateCompatibleBitmap(screen_dc, w, h);
            let old = SelectObject(mem_dc, orig_bmp);
            BitBlt(mem_dc, 0, 0, w, h, screen_dc, 0, 0, SRCCOPY);
            SelectObject(mem_dc, old);

            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [std::mem::zeroed(); 1],
            };

            let mut bgra = vec![0u8; (w * h * 4) as usize];
            GetDIBits(
                mem_dc,
                orig_bmp,
                0,
                h as u32,
                bgra.as_mut_ptr() as *mut _,
                &mut bmi,
                DIB_RGB_COLORS,
            );

            // Build RGBA for PNG export + pre-dimmed BGRA (~55% brightness) for crisp snipping veil
            let mut rgba = vec![255u8; bgra.len()];
            let mut dim_bgra = vec![255u8; bgra.len()];
            for i in (0..bgra.len()).step_by(4) {
                let b = bgra[i];
                let g = bgra[i + 1];
                let r = bgra[i + 2];
                rgba[i] = r;
                rgba[i + 1] = g;
                rgba[i + 2] = b;
                rgba[i + 3] = 255;

                dim_bgra[i] = ((b as u16 * 55) / 100) as u8;
                dim_bgra[i + 1] = ((g as u16 * 55) / 100) as u8;
                dim_bgra[i + 2] = ((r as u16 * 55) / 100) as u8;
                dim_bgra[i + 3] = 255;
            }

            let dim_bmp = CreateCompatibleBitmap(screen_dc, w, h);
            SetDIBits(
                mem_dc,
                dim_bmp,
                0,
                h as u32,
                dim_bgra.as_ptr() as *const _,
                &bmi,
                DIB_RGB_COLORS,
            );

            DeleteDC(mem_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);

            Some((w, h, rgba, orig_bmp, dim_bmp))
        }
    }

    fn post_clip_async(server_url: String, payload: serde_json::Value) {
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            if let Ok(rt) = rt {
                let _ = rt.block_on(async move {
                    let client = reqwest::Client::new();
                    let _ = client
                        .post(format!("{server_url}/api/clips"))
                        .json(&payload)
                        .send()
                        .await;
                });
            }
        });
    }

    fn begin_capture(mode: CaptureMode) {
        let already_capturing = STATE.with(|s| !s.borrow().capture_hwnd.is_null());
        if already_capturing {
            return;
        }

        let Some((w, h, rgba, orig_bitmap, dim_bitmap)) = capture_full_screen() else {
            return;
        };

        let target_title = STATE.with(|s| {
            let mut st = s.borrow_mut();
            let title = st.last_target_title.clone();
            if let Some(prev) = st.capture.take() {
                unsafe {
                    DeleteObject(prev.orig_bitmap);
                    DeleteObject(prev.dim_bitmap);
                }
            }
            st.capture = Some(CaptureSession {
                mode,
                screen_w: w,
                screen_h: h,
                rgba,
                orig_bitmap,
                dim_bitmap,
                dragging: false,
                confirming: false,
                accept_rect: RECT { left: 0, top: 0, right: 0, bottom: 0 },
                reject_rect: RECT { left: 0, top: 0, right: 0, bottom: 0 },
                points: Vec::new(),
                window_title: title.clone(),
            });
            title
        });

        let class_name = wide("ShoelaceCaptureOverlay");
        let title_w = wide(&format!("Shoelace Snip ({target_title})"));
        unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class_name.as_ptr(),
                title_w.as_ptr(),
                WS_POPUP | WS_VISIBLE,
                0,
                0,
                w,
                h,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            STATE.with(|s| s.borrow_mut().capture_hwnd = hwnd);
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_CROSS));
        }
    }

    fn finish_capture(commit: bool) {
        let (hwnd, server_url, session_opt) = STATE.with(|s| {
            let mut st = s.borrow_mut();
            let hwnd = st.capture_hwnd;
            st.capture_hwnd = std::ptr::null_mut();
            (hwnd, st.server_url.clone(), st.capture.take())
        });

        if !hwnd.is_null() {
            unsafe {
                ReleaseCapture();
                DestroyWindow(hwnd);
            }
        }

        if let Some(session) = session_opt {
            unsafe {
                DeleteObject(session.orig_bitmap);
                DeleteObject(session.dim_bitmap);
            }
            if commit && session.points.len() >= 2 {
                let mut min_x = i32::MAX;
                let mut min_y = i32::MAX;
                let mut max_x = i32::MIN;
                let mut max_y = i32::MIN;
                for &(x, y) in &session.points {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
                let pad = 4;
                let x0 = (min_x - pad).clamp(0, session.screen_w - 1) as u32;
                let y0 = (min_y - pad).clamp(0, session.screen_h - 1) as u32;
                let x1 = (max_x + pad).clamp(0, session.screen_w - 1) as u32;
                let y1 = (max_y + pad).clamp(0, session.screen_h - 1) as u32;
                let cw = x1.saturating_sub(x0);
                let ch = y1.saturating_sub(y0);

                if cw >= 12 && ch >= 12 {
                    if let Some(full_img) = ImageBuffer::<Rgba<u8>, _>::from_raw(
                        session.screen_w as u32,
                        session.screen_h as u32,
                        session.rgba,
                    ) {
                        let cropped =
                            image::imageops::crop_imm(&full_img, x0, y0, cw, ch).to_image();
                        let mut png_bytes = Vec::new();
                        let mut cursor = std::io::Cursor::new(&mut png_bytes);
                        if cropped.write_to(&mut cursor, image::ImageFormat::Png).is_ok() {
                            let b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
                            let mode_str = match session.mode {
                                CaptureMode::Box => "box",
                                CaptureMode::Lasso => "lasso",
                            };
                            let clipboard_hint = read_clipboard_text()
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty() && s.len() < 4000);
                            let payload = serde_json::json!({
                                "mode": mode_str,
                                "window_title": session.window_title,
                                "raw_text": clipboard_hint,
                                "image_base64": b64,
                                "cropped_hint": true,
                            });
                            post_clip_async(server_url, payload);
                        }
                    }
                }
            }
        }
    }

    fn draw_button(
        hdc: HDC,
        rect: RECT,
        fill: COLORREF,
        border: COLORREF,
        text_color: COLORREF,
        label: &str,
    ) {
        unsafe {
            let brush = CreateSolidBrush(fill);
            let pen = CreatePen(PS_SOLID as i32, 1, border);
            let old_b = SelectObject(hdc, brush);
            let old_p = SelectObject(hdc, pen);
            RoundRect(hdc, rect.left, rect.top, rect.right, rect.bottom, 6, 6);
            SelectObject(hdc, old_b);
            SelectObject(hdc, old_p);
            DeleteObject(brush);
            DeleteObject(pen);

            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, text_color);
            let mut r = rect;
            let w = wide(label);
            DrawTextW(
                hdc,
                w.as_ptr(),
                -1,
                &mut r,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }
    }

    fn toggle_arm(mode: CaptureMode) {
        STATE.with(|s| {
            let mut st = s.borrow_mut();
            if st.armed_mode == Some(mode) {
                st.armed_mode = None;
            } else {
                st.armed_mode = Some(mode);
            }
            if !st.toolbar_hwnd.is_null() {
                unsafe {
                    InvalidateRect(st.toolbar_hwnd, std::ptr::null(), 1);
                }
            }
        });
    }

    unsafe extern "system" fn toolbar_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_CREATE => {
                unsafe {
                    // 30ms timer tracks active window AND Tab-hold trigger cleanly without hooking all keys
                    SetTimer(hwnd, TIMER_POLL, 30, None);
                    RegisterHotKey(hwnd, HOTKEY_LASSO, MOD_CONTROL | MOD_SHIFT, b'L' as u32);
                    RegisterHotKey(hwnd, HOTKEY_BOX, MOD_CONTROL | MOD_SHIFT, b'B' as u32);
                }
                0
            }
            WM_TIMER => {
                if wparam == TIMER_POLL {
                    let fg = unsafe { GetForegroundWindow() };
                    let tab_down = is_tab_pressed();
                    let mut should_begin: Option<CaptureMode> = None;
                    let mut should_cancel = false;

                    STATE.with(|s| {
                        let mut st = s.borrow_mut();
                        if !fg.is_null() && fg != st.toolbar_hwnd && fg != st.capture_hwnd {
                            let title = read_window_title(fg);
                            if !title.is_empty() && !title.starts_with("Shoelace") {
                                st.last_target_title = title;
                            }
                        }

                        // Tab-hold workflow:
                        // When armed (Lasso or Box), holding Tab activates the snipping overlay & crosshair.
                        // Releasing Tab before starting a drag cancels cleanly so normal cursor stays free!
                        if let Some(mode) = st.armed_mode {
                            if tab_down && !st.tab_was_down && st.capture_hwnd.is_null() {
                                should_begin = Some(mode);
                            } else if !tab_down && !st.capture_hwnd.is_null() {
                                let busy = st
                                    .capture
                                    .as_ref()
                                    .map(|c| c.dragging || c.confirming)
                                    .unwrap_or(false);
                                if !busy {
                                    should_cancel = true;
                                }
                            }
                        }
                        st.tab_was_down = tab_down;
                    });

                    if let Some(mode) = should_begin {
                        begin_capture(mode);
                    } else if should_cancel {
                        finish_capture(false);
                    }
                }
                0
            }
            WM_HOTKEY => {
                match wparam as i32 {
                    HOTKEY_LASSO => toggle_arm(CaptureMode::Lasso),
                    HOTKEY_BOX => toggle_arm(CaptureMode::Box),
                    _ => {}
                }
                0
            }
            WM_PAINT => {
                unsafe {
                    let mut ps: PAINTSTRUCT = std::mem::zeroed();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    let bg = CreateSolidBrush(rgb(37, 37, 38));
                    let full = RECT {
                        left: 0,
                        top: 0,
                        right: BAR_W,
                        bottom: BAR_H,
                    };
                    FillRect(hdc, &full, bg);
                    DeleteObject(bg);

                    let border_pen = CreatePen(PS_SOLID as i32, 1, rgb(68, 68, 70));
                    let old_bp = SelectObject(hdc, border_pen);
                    let old_bb = SelectObject(hdc, GetStockObject(NULL_BRUSH as i32));
                    Rectangle(hdc, 0, 0, BAR_W, BAR_H);
                    SelectObject(hdc, old_bb);
                    SelectObject(hdc, old_bp);
                    DeleteObject(border_pen);

                    let font = CreateFontW(
                        14,
                        0,
                        0,
                        0,
                        600,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        wide("Segoe UI").as_ptr(),
                    );
                    let old_f = SelectObject(hdc, font);

                    let armed = STATE.with(|s| s.borrow().armed_mode);
                    let lasso_on = armed == Some(CaptureMode::Lasso);
                    let box_on = armed == Some(CaptureMode::Box);

                    // [Lasso] [Box] [Text] [Live] [Hold Tab / Idle] [X]
                    draw_button(
                        hdc,
                        RECT { left: 6, top: 5, right: 62, bottom: 33 },
                        if lasso_on { rgb(14, 99, 156) } else { rgb(50, 50, 52) },
                        if lasso_on { rgb(59, 130, 246) } else { rgb(72, 72, 76) },
                        rgb(240, 240, 240),
                        "Lasso",
                    );
                    draw_button(
                        hdc,
                        RECT { left: 66, top: 5, right: 112, bottom: 33 },
                        if box_on { rgb(14, 99, 156) } else { rgb(50, 50, 52) },
                        if box_on { rgb(59, 130, 246) } else { rgb(72, 72, 76) },
                        rgb(240, 240, 240),
                        "Box",
                    );
                    draw_button(
                        hdc,
                        RECT { left: 116, top: 5, right: 162, bottom: 33 },
                        rgb(50, 50, 52),
                        rgb(72, 72, 76),
                        rgb(240, 240, 240),
                        "Text",
                    );
                    draw_button(
                        hdc,
                        RECT { left: 166, top: 5, right: 212, bottom: 33 },
                        rgb(50, 50, 52),
                        rgb(72, 72, 76),
                        rgb(240, 240, 240),
                        "Live",
                    );

                    // Mode hint pill (shows "Hold Tab" when armed, "Click mode" when idle)
                    let hint = if armed.is_some() { "Hold Tab" } else { "Disarmed" };
                    draw_button(
                        hdc,
                        RECT { left: 216, top: 5, right: 304, bottom: 33 },
                        if armed.is_some() { rgb(31, 59, 44) } else { rgb(30, 30, 32) },
                        if armed.is_some() { rgb(52, 211, 153) } else { rgb(60, 60, 64) },
                        if armed.is_some() { rgb(134, 239, 172) } else { rgb(150, 150, 155) },
                        hint,
                    );

                    draw_button(
                        hdc,
                        RECT { left: 308, top: 5, right: 336, bottom: 33 },
                        rgb(50, 50, 52),
                        rgb(72, 72, 76),
                        rgb(220, 220, 220),
                        "X",
                    );

                    SelectObject(hdc, old_f);
                    DeleteObject(font);
                    EndPaint(hwnd, &ps);
                }
                0
            }
            WM_LBUTTONDOWN => {
                let x = (lparam & 0xFFFF) as i16 as i32;
                if (6..=62).contains(&x) {
                    toggle_arm(CaptureMode::Lasso);
                } else if (66..=112).contains(&x) {
                    toggle_arm(CaptureMode::Box);
                } else if (116..=162).contains(&x) {
                    let (server_url, target) = STATE.with(|s| {
                        let st = s.borrow();
                        (st.server_url.clone(), st.last_target_title.clone())
                    });
                    if let Some(clip_txt) = read_clipboard_text() {
                        if !clip_txt.trim().is_empty() {
                            post_clip_async(
                                server_url,
                                serde_json::json!({
                                    "mode": "text",
                                    "window_title": target,
                                    "raw_text": clip_txt,
                                    "cropped_hint": true,
                                }),
                            );
                        }
                    }
                } else if (166..=212).contains(&x) {
                    let url = STATE.with(|s| format!("{}/live", s.borrow().server_url));
                    let _ = std::process::Command::new("cmd")
                        .args(["/C", "start", "", &url])
                        .spawn();
                } else if (308..=336).contains(&x) {
                    unsafe {
                        DestroyWindow(hwnd);
                    }
                }
                0
            }
            WM_DESTROY => {
                unsafe {
                    UnregisterHotKey(hwnd, HOTKEY_LASSO);
                    UnregisterHotKey(hwnd, HOTKEY_BOX);
                    PostQuitMessage(0);
                }
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    fn point_in_rect(x: i32, y: i32, r: RECT) -> bool {
        x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
    }

    fn compute_confirm_rects(cap: &mut CaptureSession) {
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        for &(px, py) in &cap.points {
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
        }
        let btn_w = 112;
        let btn_h = 34;
        let gap = 10;
        let total_w = btn_w * 2 + gap;
        let cx = ((min_x + max_x) / 2).clamp(total_w / 2 + 12, cap.screen_w - total_w / 2 - 12);
        let top = if max_y + 12 + btn_h <= cap.screen_h - 12 {
            max_y + 12
        } else {
            (min_y - 12 - btn_h).max(52)
        };
        let left = cx - total_w / 2;
        cap.accept_rect = RECT {
            left,
            top,
            right: left + btn_w,
            bottom: top + btn_h,
        };
        cap.reject_rect = RECT {
            left: left + btn_w + gap,
            top,
            right: left + total_w,
            bottom: top + btn_h,
        };
    }

    unsafe extern "system" fn capture_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_ERASEBKGND => 1, // Prevent white flicker during double-buffered paint
            WM_SETCURSOR => {
                let confirming = STATE.with(|s| {
                    s.borrow()
                        .capture
                        .as_ref()
                        .map(|c| c.confirming)
                        .unwrap_or(false)
                });
                unsafe {
                    let cur = if confirming { IDC_ARROW } else { IDC_CROSS };
                    SetCursor(LoadCursorW(std::ptr::null_mut(), cur));
                }
                1
            }
            WM_KEYDOWN => {
                let vk = wparam as u16;
                if vk == VK_ESCAPE {
                    finish_capture(false);
                } else if vk == VK_RETURN || vk == VK_SPACE {
                    let confirming = STATE.with(|s| {
                        s.borrow()
                            .capture
                            .as_ref()
                            .map(|c| c.confirming)
                            .unwrap_or(false)
                    });
                    if confirming {
                        finish_capture(true);
                    }
                }
                0
            }
            WM_RBUTTONUP => {
                finish_capture(false);
                0
            }
            WM_LBUTTONDOWN => {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;

                // If currently awaiting Accept/Reject confirmation, handle button clicks!
                let confirm_action: Option<bool> = STATE.with(|s| {
                    let st = s.borrow();
                    if let Some(cap) = st.capture.as_ref() {
                        if cap.confirming {
                            if point_in_rect(x, y, cap.accept_rect) {
                                return Some(true);
                            }
                            if point_in_rect(x, y, cap.reject_rect) {
                                return Some(false);
                            }
                            // Clicking outside starts a fresh re-draw without exiting!
                            return None;
                        }
                    }
                    None
                });

                if let Some(commit) = confirm_action {
                    finish_capture(commit);
                    return 0;
                }

                STATE.with(|s| {
                    if let Some(cap) = s.borrow_mut().capture.as_mut() {
                        cap.confirming = false;
                        cap.dragging = true;
                        cap.points.clear();
                        cap.points.push((x, y));
                    }
                });
                unsafe {
                    SetCapture(hwnd);
                    SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_CROSS));
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                0
            }
            WM_MOUSEMOVE => {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                let redraw = STATE.with(|s| {
                    let mut st = s.borrow_mut();
                    if let Some(cap) = st.capture.as_mut() {
                        if cap.dragging {
                            match cap.mode {
                                CaptureMode::Box => {
                                    if cap.points.len() == 1 {
                                        cap.points.push((x, y));
                                    } else if cap.points.len() >= 2 {
                                        cap.points[1] = (x, y);
                                    }
                                    return true;
                                }
                                CaptureMode::Lasso => {
                                    // Smooth sampling: ignore 1px jitter for clean lasso curves
                                    if let Some(&(lx, ly)) = cap.points.last() {
                                        let dx = x - lx;
                                        let dy = y - ly;
                                        if dx * dx + dy * dy >= 9 {
                                            cap.points.push((x, y));
                                            return true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    false
                });
                if redraw {
                    unsafe {
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                }
                0
            }
            WM_LBUTTONUP => {
                unsafe {
                    ReleaseCapture();
                }
                let enter_confirm = STATE.with(|s| {
                    let mut st = s.borrow_mut();
                    if let Some(cap) = st.capture.as_mut() {
                        if !cap.dragging {
                            return false;
                        }
                        cap.dragging = false;
                        if cap.points.len() >= 2 {
                            let mut min_x = i32::MAX;
                            let mut min_y = i32::MAX;
                            let mut max_x = i32::MIN;
                            let mut max_y = i32::MIN;
                            for &(px, py) in &cap.points {
                                min_x = min_x.min(px);
                                min_y = min_y.min(py);
                                max_x = max_x.max(px);
                                max_y = max_y.max(py);
                            }
                            if (max_x - min_x) >= 12 && (max_y - min_y) >= 12 {
                                cap.confirming = true;
                                compute_confirm_rects(cap);
                                return true;
                            }
                        }
                    }
                    false
                });

                if enter_confirm {
                    unsafe {
                        SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_ARROW));
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                } else {
                    finish_capture(false);
                }
                0
            }
            WM_PAINT => {
                unsafe {
                    let mut ps: PAINTSTRUCT = std::mem::zeroed();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    STATE.with(|s| {
                        let st = s.borrow();
                        if let Some(cap) = st.capture.as_ref() {
                            // Double-buffered offscreen DC (zero flicker!)
                            let back_dc = CreateCompatibleDC(hdc);
                            let back_bmp = CreateCompatibleBitmap(hdc, cap.screen_w, cap.screen_h);
                            let old_back = SelectObject(back_dc, back_bmp);

                            let src_dc = CreateCompatibleDC(hdc);

                            // 1. Draw dimmed screen backdrop
                            let old_src = SelectObject(src_dc, cap.dim_bitmap);
                            BitBlt(
                                back_dc,
                                0,
                                0,
                                cap.screen_w,
                                cap.screen_h,
                                src_dc,
                                0,
                                0,
                                SRCCOPY,
                            );

                            // 2. Cut out the selected Box or Freehand Lasso polygon at full brightness!
                            if cap.points.len() >= 2 {
                                let region = match cap.mode {
                                    CaptureMode::Box => {
                                        let (x0, y0) = cap.points[0];
                                        let (x1, y1) = cap.points[1];
                                        CreateRectRgn(
                                            x0.min(x1),
                                            y0.min(y1),
                                            x0.max(x1),
                                            y0.max(y1),
                                        )
                                    }
                                    CaptureMode::Lasso if cap.points.len() >= 3 => {
                                        let pts: Vec<POINT> = cap
                                            .points
                                            .iter()
                                            .map(|&(x, y)| POINT { x, y })
                                            .collect();
                                        CreatePolygonRgn(
                                            pts.as_ptr(),
                                            pts.len() as i32,
                                            ALTERNATE as i32,
                                        )
                                    }
                                    _ => std::ptr::null_mut(),
                                };

                                if !region.is_null() {
                                    SelectClipRgn(back_dc, region);
                                    SelectObject(src_dc, cap.orig_bitmap);
                                    BitBlt(
                                        back_dc,
                                        0,
                                        0,
                                        cap.screen_w,
                                        cap.screen_h,
                                        src_dc,
                                        0,
                                        0,
                                        SRCCOPY,
                                    );
                                    SelectClipRgn(back_dc, std::ptr::null_mut());
                                    DeleteObject(region);
                                }

                                // 3. Draw crisp dual-stroke pro selection border
                                let outer_pen = CreatePen(PS_SOLID as i32, 3, rgb(15, 23, 42));
                                let inner_pen = CreatePen(PS_SOLID as i32, 2, rgb(96, 165, 250));
                                let dash_pen = CreatePen(PS_DASH as i32, 1, rgb(255, 255, 255));
                                let null_brush = GetStockObject(NULL_BRUSH as i32);
                                let old_b = SelectObject(back_dc, null_brush);

                                match cap.mode {
                                    CaptureMode::Box => {
                                        let (x0, y0) = cap.points[0];
                                        let (x1, y1) = cap.points[1];
                                        let (l, t, r, b) =
                                            (x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1));
                                        let old_p = SelectObject(back_dc, outer_pen);
                                        Rectangle(back_dc, l, t, r, b);
                                        SelectObject(back_dc, inner_pen);
                                        Rectangle(back_dc, l, t, r, b);
                                        SelectObject(back_dc, old_p);
                                    }
                                    CaptureMode::Lasso => {
                                        let pts: Vec<POINT> = cap
                                            .points
                                            .iter()
                                            .map(|&(x, y)| POINT { x, y })
                                            .collect();
                                        let old_p = SelectObject(back_dc, outer_pen);
                                        Polyline(back_dc, pts.as_ptr(), pts.len() as i32);
                                        SelectObject(back_dc, inner_pen);
                                        Polyline(back_dc, pts.as_ptr(), pts.len() as i32);

                                        // Dashed closing line back to start point
                                        SetBkMode(back_dc, OPAQUE as i32);
                                        SetBkColor(back_dc, rgb(30, 41, 59));
                                        SelectObject(back_dc, dash_pen);
                                        let mut tmp = POINT { x: 0, y: 0 };
                                        let last = pts[pts.len() - 1];
                                        let first = pts[0];
                                        MoveToEx(back_dc, last.x, last.y, &mut tmp);
                                        LineTo(back_dc, first.x, first.y);
                                        SetBkMode(back_dc, TRANSPARENT as i32);

                                        // Crisp anchor dot at lasso origin
                                        let dot_b = CreateSolidBrush(rgb(96, 165, 250));
                                        let dot_p = CreatePen(PS_SOLID as i32, 1, rgb(255, 255, 255));
                                        SelectObject(back_dc, dot_b);
                                        SelectObject(back_dc, dot_p);
                                        Ellipse(
                                            back_dc,
                                            first.x - 5,
                                            first.y - 5,
                                            first.x + 5,
                                            first.y + 5,
                                        );
                                        SelectObject(back_dc, old_p);
                                        DeleteObject(dot_b);
                                        DeleteObject(dot_p);
                                    }
                                }

                                SelectObject(back_dc, old_b);
                                DeleteObject(outer_pen);
                                DeleteObject(inner_pen);
                                DeleteObject(dash_pen);
                            }

                            // 4. Subtle top pill showing active mode + size
                            let font = CreateFontW(
                                14,
                                0,
                                0,
                                0,
                                600,
                                0,
                                0,
                                0,
                                0,
                                0,
                                0,
                                0,
                                0,
                                wide("Segoe UI").as_ptr(),
                            );
                            let old_f = SelectObject(back_dc, font);
                            let mode_label = match cap.mode {
                                CaptureMode::Box => "Box Select",
                                CaptureMode::Lasso => "Freehand Lasso",
                            };
                            let banner_text = if cap.confirming {
                                format!("Shoelace {mode_label} · Click Accept (Enter) or Reject (Esc) · Drag again to redraw")
                            } else {
                                format!("Shoelace {mode_label} · Drag to clip · Release Tab or Esc to cancel")
                            };
                            let banner = RECT {
                                left: (cap.screen_w - 520) / 2,
                                top: 14,
                                right: (cap.screen_w + 520) / 2,
                                bottom: 44,
                            };
                            draw_button(
                                back_dc,
                                banner,
                                rgb(37, 37, 38),
                                rgb(75, 85, 99),
                                rgb(229, 231, 235),
                                &banner_text,
                            );

                            // 5. Floating Accept / Reject buttons when confirming selection
                            if cap.confirming {
                                draw_button(
                                    back_dc,
                                    cap.accept_rect,
                                    rgb(22, 163, 74),
                                    rgb(74, 222, 128),
                                    rgb(255, 255, 255),
                                    "Accept (Enter)",
                                );
                                draw_button(
                                    back_dc,
                                    cap.reject_rect,
                                    rgb(185, 28, 28),
                                    rgb(248, 113, 113),
                                    rgb(255, 255, 255),
                                    "Reject (Esc)",
                                );
                            }
                            SelectObject(back_dc, old_f);
                            DeleteObject(font);

                            // Single flicker-free blit to screen
                            BitBlt(hdc, 0, 0, cap.screen_w, cap.screen_h, back_dc, 0, 0, SRCCOPY);

                            SelectObject(src_dc, old_src);
                            DeleteDC(src_dc);
                            SelectObject(back_dc, old_back);
                            DeleteObject(back_bmp);
                            DeleteDC(back_dc);
                        }
                    });
                    EndPaint(hwnd, &ps);
                }
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    pub fn run_overlay(server_url: &str) {
        STATE.with(|s| {
            s.borrow_mut().server_url = server_url.to_string();
        });

        unsafe {
            SetProcessDPIAware();
            let hinst = GetModuleHandleW(std::ptr::null());
            let bar_class = wide("ShoelaceFloatingBar");
            let cap_class = wide("ShoelaceCaptureOverlay");

            let wc_bar = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(toolbar_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: std::ptr::null_mut(),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: bar_class.as_ptr(),
            };
            RegisterClassW(&wc_bar);

            let wc_cap = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(capture_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: std::ptr::null_mut(),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_CROSS),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: cap_class.as_ptr(),
            };
            RegisterClassW(&wc_cap);

            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let x = (screen_w - BAR_W - 18).max(12);
            let y = 46; // Sits neatly below window close/tab buttons

            let title = wide("Shoelace Overlay");
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                bar_class.as_ptr(),
                title.as_ptr(),
                WS_POPUP | WS_VISIBLE,
                x,
                y,
                BAR_W,
                BAR_H,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            STATE.with(|s| s.borrow_mut().toolbar_hwnd = hwnd);
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);

            println!(
                "Shoelace desktop overlay active: click Lasso/Box to arm, then HOLD TAB + DRAG to clip (no conflict with normal cursor)."
            );

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

#[cfg(windows)]
pub fn run_overlay(server_url: &str) {
    win_impl::run_overlay(server_url);
}

#[cfg(not(windows))]
pub fn run_overlay(server_url: &str) {
    eprintln!("Native desktop overlay is Windows-only. Open {server_url}/live in your browser to use the interactive clipper.");
}
